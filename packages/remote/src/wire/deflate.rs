//! One independent DEFLATE stream per block. Callers bound the decoded size
//! before allocating the destination. Never accept partial or trailing data.
use crate::{RemoteError, Result};
use miniz_oxide::{
    deflate::compress_to_vec,
    inflate::{
        TINFLStatus,
        core::{
            DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        },
    },
};

pub(crate) fn smaller(bytes: &[u8], overhead: usize) -> Option<Vec<u8>> {
    if bytes.len() < 2048 {
        return None;
    }
    let compressed = compress_to_vec(bytes, 1);
    (compressed.len() + overhead < bytes.len()).then_some(compressed)
}

pub(crate) fn inflate_exact(compressed: &[u8], output: &mut [u8]) -> Result<()> {
    let (status, consumed, written) = decompress(
        &mut Box::<DecompressorOxide>::default(),
        compressed,
        output,
        0,
        TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    );
    if status != TINFLStatus::Done || consumed != compressed.len() || written != output.len() {
        return Err(RemoteError::Protocol);
    }
    Ok(())
}
