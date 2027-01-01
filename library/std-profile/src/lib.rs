//! One topological inventory for independently feature-gated Std consumers.
//! Cargo may unify source features with the analyzer's full inventory. Expand
//! the table in the consuming crate so that cannot enable runtime providers.

/// Supply group names and dependencies to a consumer's local table generator.
#[macro_export]
macro_rules! std_groups {
    ($consumer:ident) => {
        $consumer! {
            Collections => "collections",
            Math => "math",
            Json => "json" requires [Collections],
            Random => "random" requires [Collections],
            Debug => "debug",
            Io => "io",
            Log => "log",
            Time => "time",
            Bytes => "bytes",
            Digest => "digest",
        }
    };
}

/// Additional top-level modules selected with `bytes`, not profile names.
pub const BYTE_CODECS: &[&str] = &["binary", "hex", "base64"];

/// Match authored module roots to the group that owns their documents.
pub fn group_name(root: &str) -> &str {
    if BYTE_CODECS.contains(&root) {
        "bytes"
    } else {
        root
    }
}

/// Compute transitive selections once per consumer, in installation order.
pub const fn closures<const N: usize>(dependencies: [&[usize]; N]) -> [[bool; N]; N] {
    let mut sets = [[false; N]; N];
    let mut i = 0;
    while i < N {
        sets[i][i] = true;
        let mut j = 0;
        while j < dependencies[i].len() {
            let parent = dependencies[i][j];
            assert!(parent < i);
            let mut k = 0;
            while k <= parent {
                sets[i][k] |= sets[parent][k];
                k += 1;
            }
            j += 1;
        }
        i += 1;
    }
    sets
}
