//! Select authored Std files without loading executable images or services.

use crate::{output_modules, packaged_modules, prelude};
use kagari_source::{library_source::packaged_text, source::SourceFile};
use kagari_std_profile::{closures, group_name, std_groups};
use std::sync::{Arc, OnceLock};

macro_rules! groups {
    ($( $group:ident => $name:literal $(requires [$($dependency:ident),*])? ),* $(,)?) => {
        enum Group { $($group,)* }

        const NAMES: &[&str] = &[$($name,)*];
        const AVAILABLE: Profile = Profile([$(cfg!(feature = $name),)*]);
        const DEPENDENCIES: [[bool; NAMES.len()]; NAMES.len()] = closures([
            $(&[$($(Group::$dependency as usize),*)?],)*
        ]);
        fn index(name: &str) -> Option<usize> {
            match name {
                $($name => Some(Group::$group as usize),)*
                _ => None,
            }
        }
    };
}

std_groups!(groups);

/// Dependency-closed subset of the source modules compiled into this tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile([bool; NAMES.len()]);

impl Default for Profile {
    fn default() -> Self {
        AVAILABLE
    }
}

impl Profile {
    /// Resolve group names. An empty iterator explicitly selects Core and Alloc alone.
    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut result = Self([false; NAMES.len()]);
        for name in names {
            let i = index(name)
                .filter(|&i| AVAILABLE.0[i])
                .ok_or_else(|| format!("unknown or unavailable Std module `{name}`"))?;
            for (flag, include) in result.0.iter_mut().zip(DEPENDENCIES[i]) {
                *flag |= include;
            }
        }
        Ok(result)
    }

    pub fn is_empty(self) -> bool {
        !self.0.contains(&true)
    }

    /// Share the source identity of each prelude variant across snapshots.
    pub fn documents(self) -> impl Iterator<Item = Arc<SourceFile>> {
        packaged_modules()
            .iter()
            .chain(output_modules())
            .filter_map(move |file| {
                if self.is_empty() {
                    return None;
                }
                let name = file.module_identity().segment(0)?;
                if let Some(i) = index(group_name(name)) {
                    return self.0[i].then(|| Arc::clone(file));
                }
                if name == "prelude" {
                    return Some(prelude_file(
                        file,
                        self.0[Group::Collections as usize],
                        self.0[Group::Math as usize],
                    ));
                }
                Some(Arc::clone(file))
            })
    }
}

fn prelude_file(file: &Arc<SourceFile>, collections: bool, math: bool) -> Arc<SourceFile> {
    if (collections, math) == (cfg!(feature = "collections"), cfg!(feature = "math")) {
        return Arc::clone(file);
    }
    static VARIANTS: [[OnceLock<Arc<SourceFile>>; 2]; 2] =
        [const { [const { OnceLock::new() }; 2] }; 2];
    Arc::clone(
        VARIANTS[collections as usize][math as usize].get_or_init(|| {
            let text = packaged_text(prelude(collections, math));
            Arc::new(
                SourceFile::new_in_module(file.name(), text, file.module_identity().clone())
                    .expect("valid authored Std prelude"),
            )
        }),
    )
}

#[cfg(all(test, feature = "time", feature = "bytes", feature = "math"))]
#[test]
fn byte_codecs_follow_the_group_not_the_common_prelude() {
    let roots = |group| {
        Profile::from_names([group])
            .unwrap()
            .documents()
            .filter_map(|file| match file.module_identity().segment(0)? {
                root @ ("hex" | "binary" | "base64" | "bytes" | "time") => Some(root.to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(roots("math").is_empty());
    assert_eq!(roots("time"), ["time"]);
    assert_eq!(roots("bytes"), ["base64", "binary", "bytes", "hex"]);
    for name in ["base64", "binary", "hex"] {
        assert!(Profile::from_names([name]).is_err());
    }
}

/// List every embedded file identity for reverse navigation, including the
/// different documents that can share the virtual name of the prelude.
pub fn all_documents() -> impl Iterator<Item = Arc<SourceFile>> {
    let mut documents = Vec::new();
    for file in packaged_modules().iter().chain(output_modules()) {
        if file.module_identity().segment(0) == Some("prelude") {
            for collections in [false, true]
                .into_iter()
                .filter(|&on| !on || cfg!(feature = "collections"))
            {
                for math in [false, true]
                    .into_iter()
                    .filter(|&on| !on || cfg!(feature = "math"))
                {
                    documents.push(prelude_file(file, collections, math));
                }
            }
        } else {
            documents.push(Arc::clone(file));
        }
    }
    documents.into_iter()
}
