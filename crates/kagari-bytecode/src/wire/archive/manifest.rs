//! Manifests and local record pools share a codec. Independent 64 KiB blocks bound work
//! between polls. The ISA prefix stays available before decompression.

use crate::wire::{
    Error, ISA_VERSION, MAGIC, check_cancel,
    io::{Budget, Input, Output, reserve},
    limit, require,
};
use kagari_base::{cancellation::CancellationToken, observe};
use lz4_flex::block::{compress, decompress_into, get_maximum_output_size};

const BLOCK: usize = 64 * 1024;
const RAW: u32 = 1 << 31;

pub(super) fn pack(bytes: &[u8], cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    let mut output = Output::new(cancel);
    output.bytes(&MAGIC)?;
    output.bytes(&ISA_VERSION.to_le_bytes())?;
    pack_blocks(bytes, &mut output)?;
    Ok(output.bytes)
}

pub(in crate::wire) fn pack_blocks(rest: &[u8], output: &mut Output<'_>) -> Result<(), Error> {
    let _stage = observe::span("archive.compress");
    let cancel = output.cancel;
    output.w(u32::try_from(rest.len()).map_err(|_| Error::Limit("expanded section length"))?)?;
    for block in rest.chunks(BLOCK) {
        check_cancel(cancel)?;
        observe::count("archive.input_bytes", block.len());
        let encoded = compress(block);
        if encoded.len() >= block.len() {
            output.w(RAW | block.len() as u32)?;
            output.bytes(block)?;
        } else {
            output.w(encoded.len() as u32)?;
            output.bytes(&encoded)?;
        }
    }
    Ok(())
}

pub(super) fn unpack(bytes: &[u8], cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    let budget = Budget::new(bytes.len());
    let mut input = Input::new(bytes, cancel, &budget);
    prefix(&mut input)?;
    // F7 counts the expanded Blocks payload. The graph prefix is framing.
    let mut out = Vec::new();
    unpack_blocks(&mut input, &mut out)?;
    Ok(out)
}

pub(in crate::wire) fn prefix(input: &mut Input<'_, '_>) -> Result<(), Error> {
    require(input.take(4)? == MAGIC, "manifest magic")?;
    let isa = u16::from_le_bytes(input.fixed()?);
    if isa != ISA_VERSION {
        return Err(Error::UnsupportedIsa(isa));
    }
    Ok(())
}

pub(super) fn unpack_blocks(input: &mut Input<'_, '_>, out: &mut Vec<u8>) -> Result<(), Error> {
    read_blocks(input, out)?;
    input.finish()
}

pub(in crate::wire) fn read_blocks(
    input: &mut Input<'_, '_>,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let _stage = observe::span("archive.inflate");
    let cancel = input.cancel;
    let total = input.w()? as usize;
    // Each block has a length field and at least one data byte.
    require(
        total.div_ceil(BLOCK) <= input.bytes.len() / 5,
        "truncated compressed section",
    )?;
    let end = out
        .len()
        .checked_add(total)
        .ok_or(Error::Limit("expanded section length"))?;
    while out.len() < end {
        check_cancel(cancel)?;
        let size = BLOCK.min(end - out.len());
        let field = input.w()?;
        if field & RAW != 0 {
            require((field & !RAW) as usize == size, "manifest block length")?;
            let data = input.take(size)?;
            reserve(out, size)?;
            out.extend_from_slice(data);
            continue;
        }
        let length = field as usize;
        require(length != 0, "empty compressed block")?;
        limit(
            length,
            get_maximum_output_size(size),
            "compressed manifest block",
        )?;
        let data = input.take(length)?;
        let start = out.len();
        reserve(out, size)?;
        out.resize(start + size, 0);
        let actual = decompress_into(data, &mut out[start..])
            .map_err(|_| Error::Invalid("compressed manifest block"))?;
        require(actual == size, "manifest block length")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: usize = 6;

    #[test]
    fn raw_and_compressed_blocks_agree_around_the_cutoff() {
        let cancel = CancellationToken::default();
        for size in [BLOCK - 1, BLOCK, BLOCK + 1] {
            let input = vec![0x3a; size];
            let packed = pack(&input, &cancel).unwrap();
            assert!(packed.len() < size);
            let mut raw = b"KBC2\x02\x00".to_vec();
            raw.extend((size as u32).to_le_bytes());
            for block in input.chunks(BLOCK) {
                raw.extend((RAW | block.len() as u32).to_le_bytes());
                raw.extend(block);
            }
            for bytes in [&raw, &packed] {
                assert_eq!(unpack(bytes, &cancel).unwrap(), input);
            }
        }
    }

    #[test]
    fn expansion_is_bounded_independently_of_input_size() {
        let cancel = CancellationToken::default();
        let raw = vec![0x42; BLOCK + 7];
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
            Err(Error::Invalid("truncated compressed section"))
        ));
    }
}
