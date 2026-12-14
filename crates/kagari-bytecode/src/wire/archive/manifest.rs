//! Only the manifest is compressed. Independent 64 KiB blocks bound work
//! between polls. The ISA prefix stays available before decompression.

use crate::wire::{
    Error, ISA_VERSION, MAGIC, MAX_FILE_BYTES,
    bounds::{limit, require},
    check_cancel,
    io::{Input, Output},
};
use kagari_base::cancellation::CancellationToken;
use lz4_flex::block::{compress, decompress_into, get_maximum_output_size};

const BLOCK: usize = 64 * 1024;
const PREFIX: usize = MAGIC.len() + size_of::<u16>();

pub(super) fn pack(bytes: &[u8], cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    let mut output = Output {
        bytes: Vec::new(),
        cancel,
    };
    let (prefix, rest) = bytes.split_at_checked(PREFIX).ok_or(Error::BadMagic)?;
    output.bytes(prefix)?;
    output.record(&(rest.len() as u32))?;
    for block in rest.chunks(BLOCK) {
        check_cancel(cancel)?;
        let encoded = compress(block);
        output.record(&(encoded.len() as u32))?;
        output.bytes(&encoded)?;
    }
    Ok(output.bytes)
}

pub(super) fn unpack(bytes: &[u8], cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    let mut input = Input::new(bytes, cancel);
    require(input.bytes(4)? == MAGIC, "manifest magic")?;
    let isa = input.record::<u16>()?;
    if isa != ISA_VERSION {
        return Err(Error::UnsupportedIsa(isa));
    }
    let total = input.record::<u32>()? as usize;
    limit(total, MAX_FILE_BYTES - PREFIX, "manifest bytes")?;
    let mut out = bytes[..PREFIX].to_vec();
    while out.len() - PREFIX < total {
        check_cancel(cancel)?;
        let size = BLOCK.min(total - (out.len() - PREFIX));
        let length = input.record::<u32>()? as usize;
        limit(
            length,
            get_maximum_output_size(size),
            "compressed manifest block",
        )?;
        let data = input.bytes(length)?;
        let start = out.len();
        out.resize(start + size, 0);
        let actual = decompress_into(data, &mut out[start..])
            .map_err(|_| Error::Invalid("compressed manifest block"))?;
        require(actual == size, "manifest block length")?;
    }
    if !input.bytes.is_empty() {
        return Err(Error::TrailingBytes);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expansion_is_bounded_independently_of_input_size() {
        let cancel = CancellationToken::default();
        let mut raw = MAGIC.to_vec();
        raw.extend(ISA_VERSION.to_le_bytes());
        raw.resize(PREFIX + BLOCK + 7, 0x42);
        let mut encoded = pack(&raw, &cancel).unwrap();
        assert_eq!(unpack(&encoded, &cancel).unwrap(), raw);
        encoded[PREFIX..PREFIX + 4].copy_from_slice(&((BLOCK + 8) as u32).to_le_bytes());
        assert!(matches!(
            unpack(&encoded, &cancel),
            Err(Error::Invalid("manifest block length"))
        ));
        encoded[PREFIX..PREFIX + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            unpack(&encoded, &cancel),
            Err(Error::Limit("manifest bytes"))
        ));
    }
}
