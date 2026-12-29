//! Read-only import of files written by Genez with Gen Cypher 3.0.0.
//! Only the browser's authenticated XGF3 format is accepted.
mod error;
mod file;
mod primitives;
mod symmetric;
mod work;

use std::io::Cursor;
use symmetric::{GenCypher, SymmetricOptions};
use zeroize::Zeroizing;

pub use error::{Error, Result};

const VERSION: u8 = 3;
const SUITE_ID: u16 = 0x0301;
pub const HEADER: &[u8; 8] = b"XGF3\x03\x03\x03\x01";

/// Returns the plaintext only after authenticating the entire file and EOF.
pub fn open(
    master: &[u8],
    envelope: &[u8],
    aad: &[u8],
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>> {
    if master.len() != 64 || !envelope.starts_with(HEADER) || envelope.len() > 32 * 1024 * 1024 {
        return Err(Error::Authentication);
    }
    let cipher = GenCypher::new(
        master,
        &[],
        SymmetricOptions {
            aad_static: Some(b"genez:local-store:xgen3:v1"),
            ..Default::default()
        },
    )?;
    let mut buffer = Zeroizing::new(Vec::new());
    file::FileCipher::new(&cipher).decode_v3(
        &mut Cursor::new(envelope),
        &mut *buffer,
        file::FileOptions {
            aad: Some(aad),
            max_output_bytes: limit.min(16 * 1024 * 1024) as u64,
        },
    )?;
    Ok(buffer)
}
