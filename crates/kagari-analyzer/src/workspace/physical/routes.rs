//! Match normalized UTF-16 units. An unknown upcase mapping can match any
//! non-separator, but it cannot erase known ASCII differences elsewhere.

use super::{Overlays, check_cancel};
use kagari_base::cancellation::CancellationToken;
use std::{collections::BTreeMap, path::Path};

const UNKNOWN: u8 = 0;

fn units(path: &str) -> impl Iterator<Item = u8> + '_ {
    path.encode_utf16().map(|unit| {
        if unit < 128 {
            (unit as u8).to_ascii_lowercase()
        } else {
            UNKNOWN
        }
    })
}

fn compatible(a: u8, b: u8) -> bool {
    a == b || ((a == UNKNOWN || b == UNKNOWN) && a != b'/' && b != b'/')
}

pub(super) fn possible(a: &str, b: &str) -> bool {
    let mut right = units(b);
    units(a).all(|x| right.next().is_some_and(|y| compatible(x, y))) && right.next().is_none()
}

type Bucket<T> = Vec<(Box<[u8]>, T)>;

// Equal-width keys are sorted by folded units. Skip entire runs at the
// first incompatible unit, rather than comparing a Unicode miss with every
// path of that width. Keep the traversal iterative for long client paths.
#[derive(Debug, Default)]
struct Index<T> {
    widths: BTreeMap<usize, Bucket<T>>,
}

impl<T: Copy + Default> Index<T> {
    fn build<'a>(
        paths: impl Iterator<Item = (&'a str, T)>,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let mut index = Self::default();
        if cfg!(windows) {
            for (path, value) in paths {
                check_cancel(cancel)?;
                if Path::new(path).is_absolute() {
                    let key: Box<[_]> = units(path).collect();
                    index
                        .widths
                        .entry(key.len())
                        .or_default()
                        .push((key, value));
                }
            }
            for bucket in index.widths.values_mut() {
                check_cancel(cancel)?;
                bucket.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            }
        }
        Ok(index)
    }

    fn visit(
        &self,
        name: &str,
        mut poll: impl FnMut() -> Result<(), String>,
        mut hit: impl FnMut(T) -> Result<bool, String>,
    ) -> Result<bool, String> {
        if self.widths.is_empty() {
            return Ok(false);
        }
        let query: Vec<_> = units(name).collect();
        let Some(bucket) = self.widths.get(&query.len()) else {
            return Ok(false);
        };
        let mut pending = vec![(bucket.as_slice(), 0)];
        while let Some((rows, start)) = pending.pop() {
            poll()?;
            let first = &rows[0].0;
            let last = &rows[rows.len() - 1].0;
            let end = (start..query.len())
                .find(|&i| first[i] != last[i])
                .unwrap_or(query.len());
            if !(start..end).all(|i| compatible(first[i], query[i])) {
                continue;
            }
            if end == query.len() {
                for &(_, value) in rows {
                    poll()?;
                    if hit(value)? {
                        return Ok(true);
                    }
                }
            } else if query[end] == UNKNOWN {
                let mut rest = rows;
                while let Some((key, _)) = rest.first() {
                    let count = rest.partition_point(|row| row.0[end] == key[end]);
                    if key[end] != b'/' {
                        pending.push((&rest[..count], end + 1));
                    }
                    rest = &rest[count..];
                }
            } else {
                for unit in [UNKNOWN, query[end]] {
                    if !compatible(unit, query[end]) {
                        continue;
                    }
                    let lo = rows.partition_point(|row| row.0[end] < unit);
                    let hi = rows.partition_point(|row| row.0[end] <= unit);
                    if lo < hi {
                        pending.push((&rows[lo..hi], end + 1));
                    }
                }
            }
        }
        Ok(false)
    }
}

#[derive(Debug, Default)]
pub(in crate::workspace) struct Routes(Index<()>);

impl Routes {
    pub(in crate::workspace) fn new<'a>(
        paths: impl Iterator<Item = &'a String>,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        Index::build(paths.map(|path| (path.as_str(), ())), cancel).map(Self)
    }

    pub(in crate::workspace) fn candidate(&self, name: &str) -> bool {
        cfg!(windows)
            && Path::new(name).is_absolute()
            && self
                .0
                .visit(name, || Ok(()), |_| Ok(true))
                .expect("infallible routing")
    }
}

pub(in crate::workspace) struct Candidates<'a>(Index<&'a str>);

impl<'a> Candidates<'a> {
    pub(in crate::workspace) fn new(
        overlays: &'a Overlays,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        Index::build(
            overlays.keys().map(|path| (path.as_str(), path.as_str())),
            cancel,
        )
        .map(Self)
    }

    pub(super) fn visit(
        &self,
        name: &str,
        cancel: &CancellationToken,
        hit: impl FnMut(&'a str) -> Result<bool, String>,
    ) -> Result<bool, String> {
        self.0.visit(name, || check_cancel(cancel), hit)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn unicode_routes_prune_unrelated_runs_but_visit_every_possible_overlay() {
        let keys = (0..3000)
            .map(|i| format!("f:/pkg/m{i:04}.kgr"))
            .collect::<Vec<_>>();
        let cancel = CancellationToken::default();
        let index = Index::build(
            keys.iter()
                .map(|key| key.as_str())
                .chain(["f:/pkg/m000中.kgr", "f:/pkg/m000/.kgr"])
                .map(|key| (key, key)),
            &cancel,
        )
        .unwrap();
        let mut visited = 0;
        assert!(
            !index
                .visit(
                    "f:/pkg/x000中.kgr",
                    || {
                        visited += 1;
                        Ok(())
                    },
                    |_| panic!("unrelated path")
                )
                .unwrap()
        );
        assert_eq!(
            visited, 1,
            "a known prefix mismatch rejects the whole range"
        );
        let mut hits = Vec::new();
        index
            .visit(
                "F:/PKG/M000中.KGR",
                || check_cancel(&cancel),
                |key| {
                    hits.push(key);
                    Ok(false)
                },
            )
            .unwrap();
        hits.sort_unstable();
        let expected: Vec<_> = keys[..10]
            .iter()
            .map(String::as_str)
            .chain(["f:/pkg/m000中.kgr"])
            .collect();
        assert_eq!(hits, expected);
        let overlays = Candidates(index);
        let mut hits = Vec::new();
        overlays
            .visit("f:/pkg/m0001.kgr", &cancel, |key| {
                hits.push(key);
                Ok(false)
            })
            .unwrap();
        hits.sort_unstable();
        assert_eq!(hits, ["f:/pkg/m0001.kgr", "f:/pkg/m000中.kgr"]);
        let mut count = 0;
        let result = overlays.visit("f:/pkg/m000中.kgr", &cancel, |_| {
            count += 1;
            cancel.cancel();
            Ok(false)
        });
        assert_eq!(count, 1);
        assert_eq!(result.unwrap_err(), "project input operation cancelled");
    }
}
