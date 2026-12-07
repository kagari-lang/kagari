use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::program::SwitchTable;

use super::{LinkError, poll, scalar_bits};

#[derive(Debug)]
pub(super) struct PreparedSwitch {
    cases: Box<[(u64, i32)]>,
    default: i32,
}

impl PreparedSwitch {
    pub(super) fn link(table: &SwitchTable, cancel: &CancellationToken) -> Result<Self, LinkError> {
        let mut cases = Vec::with_capacity(table.cases.len());
        for case in &table.cases {
            poll(cancel)?;
            let bits = scalar_bits(&case.choice).expect("verified scalar switch choice");
            cases.push((bits, case.offset));
        }
        cases.sort_unstable_by_key(|&(bits, _)| bits);
        poll(cancel)?;
        Ok(Self {
            cases: cases.into_boxed_slice(),
            default: table.default,
        })
    }

    pub(super) fn offset(&self, selector: u64) -> i64 {
        let offset = self
            .cases
            .binary_search_by_key(&selector, |&(bits, _)| bits)
            .map_or(self.default, |index| self.cases[index].1);
        i64::from(offset)
    }
}
