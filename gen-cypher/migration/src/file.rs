use std::io::{Read, Write};

use zeroize::Zeroize;

use crate::{Error, GenCypher, Result, SUITE_ID, VERSION};

const FILE_MAGIC: &[u8; 4] = b"XGF3";
const FILE_FORMAT_VERSION: u8 = 3;
const FILE_HEADER_LEN: usize = 64;
const MANIFEST_PLAINTEXT_LEN: usize = 24;
const MANIFEST_MAGIC: &[u8; 4] = b"XGM3";
const RECORD_FLAG_LAST: u8 = 1;
const RECORD_FLAGS_MASK: u8 = RECORD_FLAG_LAST;
const RECORD_HEADER_LEN: usize = 13;
const MAX_PLAIN_CHUNK_SIZE: usize = 2 * 1024 * 1024;
const MAX_RECORD_CIPHERTEXT_LEN: usize = 16 * 1024 * 1024;
const MAX_FILE_AAD_LEN_V3: usize = 60 * 1024;
const MAX_CYPHER_AAD_LEN: usize = 64 * 1024;
const MAX_JS_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const FILE_AAD_DOMAIN_V3: &[u8] = b"xgen:file-record:v3:symmetric-v3";
const FILE_MANIFEST_AAD_DOMAIN_V3: &[u8] = b"xgen:file-manifest:v3:symmetric-v3";

pub struct FileOptions<'a> {
    pub aad: Option<&'a [u8]>,
    pub max_output_bytes: u64,
}

/// Terminal counters returned by streaming file transformations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileStats {
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub records: u64,
    pub file_format_version: u8,
    pub plaintext_chunk_size: Option<usize>,
}

/// Streaming file formats layered over a borrowed v3 symmetric cipher.
#[derive(Clone, Copy, Debug)]
pub struct FileCipher<'a> {
    cipher: &'a GenCypher,
}

impl<'a> FileCipher<'a> {
    #[must_use]
    pub const fn new(cipher: &'a GenCypher) -> Self {
        Self { cipher }
    }

    /// Decodes an authenticated `XGF3` container without buffering its records.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed or unauthenticated data, exceeded limits, or I/O failure.
    pub fn decode_v3<R: Read, W: Write>(
        &self,
        reader: &mut R,
        writer: &mut W,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        validate_file_aad(options.aad, MAX_FILE_AAD_LEN_V3)?;
        let mut input_bytes = 0u64;
        let mut header = read_exact_array::<FILE_HEADER_LEN, _>(reader)?;
        input_bytes += FILE_HEADER_LEN as u64;
        parse_v3_header(&header)?;
        let mut manifest_length_bytes = read_exact_array::<4, _>(reader)?;
        input_bytes += 4;
        let manifest_ciphertext_length = u32::from_be_bytes(manifest_length_bytes) as usize;
        if manifest_ciphertext_length == 0 || manifest_ciphertext_length > MAX_RECORD_CIPHERTEXT_LEN
        {
            return Err(Error::InvalidFormat("invalid encrypted manifest length"));
        }
        let mut encrypted_manifest = read_exact_vec(reader, manifest_ciphertext_length)?;
        input_bytes = input_bytes
            .checked_add(manifest_ciphertext_length as u64)
            .ok_or(Error::Limit("file input length overflow"))?;
        let mut manifest_aad = make_v3_manifest_aad(&header, options.aad.unwrap_or_default())?;
        let mut manifest_plain = self
            .cipher
            .decode(&encrypted_manifest, Some(&manifest_aad))?;
        manifest_aad.zeroize();
        let manifest = parse_v3_manifest(&manifest_plain)?;
        manifest_plain.zeroize();
        if manifest.plaintext_length > options.max_output_bytes {
            return Err(Error::Limit("declared plaintext exceeds output limit"));
        }

        let mut output_bytes = 0u64;
        let mut record_index = 0u64;
        while record_index < manifest.record_count {
            let mut record_header = read_exact_array::<RECORD_HEADER_LEN, _>(reader)?;
            input_bytes += RECORD_HEADER_LEN as u64;
            let parsed_header = parse_v3_record_header(&record_header)?;
            let is_last = record_index + 1 == manifest.record_count;
            let expected_flags = if is_last { RECORD_FLAG_LAST } else { 0 };
            let remaining = manifest
                .plaintext_length
                .checked_sub(output_bytes)
                .ok_or(Error::Authentication)?;
            let expected_plaintext_length = if is_last {
                usize::try_from(remaining).map_err(|_| Error::Authentication)?
            } else {
                manifest.chunk_size
            };
            if parsed_header.index != record_index
                || parsed_header.flags != expected_flags
                || expected_plaintext_length > manifest.chunk_size
            {
                return Err(Error::Authentication);
            }
            let mut ciphertext = read_exact_vec(reader, parsed_header.ciphertext_length)?;
            input_bytes = input_bytes
                .checked_add(parsed_header.ciphertext_length as u64)
                .ok_or(Error::Limit("file input length overflow"))?;
            let mut aad = make_v3_record_aad(
                &header,
                &encrypted_manifest,
                record_index,
                parsed_header.flags,
                expected_plaintext_length,
                options.aad.unwrap_or_default(),
            )?;
            let mut plaintext = self.cipher.decode(&ciphertext, Some(&aad))?;
            aad.zeroize();
            ciphertext.zeroize();
            record_header.zeroize();
            if plaintext.len() != expected_plaintext_length {
                plaintext.zeroize();
                return Err(Error::Authentication);
            }
            output_bytes = output_bytes
                .checked_add(plaintext.len() as u64)
                .ok_or(Error::Limit("file output length overflow"))?;
            check_output_limit(output_bytes, options.max_output_bytes)?;
            if !plaintext.is_empty() {
                writer.write_all(&plaintext)?;
            }
            plaintext.zeroize();
            record_index += 1;
        }
        ensure_eof(reader)?;
        if output_bytes != manifest.plaintext_length {
            return Err(Error::Authentication);
        }
        writer.flush()?;
        header.zeroize();
        manifest_length_bytes.zeroize();
        encrypted_manifest.zeroize();
        Ok(FileStats {
            input_bytes,
            output_bytes,
            records: record_index,
            file_format_version: FILE_FORMAT_VERSION,
            plaintext_chunk_size: Some(manifest.chunk_size),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Manifest {
    chunk_size: usize,
    plaintext_length: u64,
    record_count: u64,
}

#[derive(Clone, Copy, Debug)]
struct RecordHeader {
    flags: u8,
    index: u64,
    ciphertext_length: usize,
}

fn parse_v3_header(header: &[u8; FILE_HEADER_LEN]) -> Result<()> {
    let suite = u16::from_be_bytes(header[6..8].try_into().expect("fixed slice"));
    let flags = u16::from_be_bytes(header[8..10].try_into().expect("fixed slice"));
    let header_length = u16::from_be_bytes(header[10..12].try_into().expect("fixed slice"));
    if &header[..4] != FILE_MAGIC
        || header[4] != FILE_FORMAT_VERSION
        || header[5] != VERSION
        || suite != SUITE_ID
        || flags != 0
        || header_length as usize != FILE_HEADER_LEN
    {
        return Err(Error::InvalidFormat("unsupported or malformed XGF3 header"));
    }
    Ok(())
}

fn parse_v3_manifest(input: &[u8]) -> Result<Manifest> {
    if input.len() != MANIFEST_PLAINTEXT_LEN || &input[..4] != MANIFEST_MAGIC {
        return Err(Error::Authentication);
    }
    let chunk_size =
        u32::from_be_bytes(input[4..8].try_into().map_err(|_| Error::Authentication)?) as usize;
    let plaintext_length =
        u64::from_be_bytes(input[8..16].try_into().map_err(|_| Error::Authentication)?);
    let record_count = u64::from_be_bytes(
        input[16..24]
            .try_into()
            .map_err(|_| Error::Authentication)?,
    );
    validate_chunk_size(chunk_size).map_err(|_| Error::Authentication)?;
    if plaintext_length > MAX_JS_SAFE_INTEGER
        || record_count != expected_v3_record_count(plaintext_length, chunk_size)?
    {
        return Err(Error::Authentication);
    }
    Ok(Manifest {
        chunk_size,
        plaintext_length,
        record_count,
    })
}

fn make_v3_manifest_aad(header: &[u8], file_aad: &[u8]) -> Result<Vec<u8>> {
    if header.len() != FILE_HEADER_LEN {
        return Err(Error::InvalidArgument(
            "invalid file header for manifest AAD",
        ));
    }
    let output = pae_be(&[FILE_MANIFEST_AAD_DOMAIN_V3, header, file_aad])?;
    if output.len() > MAX_CYPHER_AAD_LEN {
        return Err(Error::Limit("manifest AAD exceeds symmetric limit"));
    }
    Ok(output)
}

fn parse_v3_record_header(input: &[u8; RECORD_HEADER_LEN]) -> Result<RecordHeader> {
    let flags = input[0];
    let index = u64::from_be_bytes(input[1..9].try_into().expect("fixed slice"));
    let ciphertext_length =
        u32::from_be_bytes(input[9..13].try_into().expect("fixed slice")) as usize;
    validate_record_fields(flags, ciphertext_length)
        .map_err(|_| Error::InvalidFormat("invalid XGF3 record header"))?;
    Ok(RecordHeader {
        flags,
        index,
        ciphertext_length,
    })
}

fn make_v3_record_aad(
    header: &[u8],
    encrypted_manifest: &[u8],
    index: u64,
    flags: u8,
    plaintext_length: usize,
    file_aad: &[u8],
) -> Result<Vec<u8>> {
    if header.len() != FILE_HEADER_LEN
        || encrypted_manifest.is_empty()
        || encrypted_manifest.len() > MAX_RECORD_CIPHERTEXT_LEN
    {
        return Err(Error::InvalidArgument("invalid record AAD inputs"));
    }
    validate_record_fields(flags, 1)?;
    let mut metadata = [0u8; 13];
    metadata[0] = flags;
    metadata[1..9].copy_from_slice(&index.to_be_bytes());
    metadata[9..13].copy_from_slice(&u32_from_usize(plaintext_length)?.to_be_bytes());
    let output = pae_be(&[
        FILE_AAD_DOMAIN_V3,
        header,
        encrypted_manifest,
        &metadata,
        file_aad,
    ])?;
    if output.len() > MAX_CYPHER_AAD_LEN {
        return Err(Error::Limit("record AAD exceeds symmetric limit"));
    }
    Ok(output)
}

fn pae_be(parts: &[&[u8]]) -> Result<Vec<u8>> {
    let mut total = 8usize;
    for part in parts {
        total = total
            .checked_add(8 + part.len())
            .ok_or(Error::Limit("file PAE length overflow"))?;
        if total > MAX_CYPHER_AAD_LEN {
            return Err(Error::Limit("file PAE exceeds symmetric AAD limit"));
        }
    }
    let mut output = Vec::with_capacity(total);
    output.extend_from_slice(&(parts.len() as u64).to_be_bytes());
    for part in parts {
        output.extend_from_slice(&(part.len() as u64).to_be_bytes());
        output.extend_from_slice(part);
    }
    Ok(output)
}

fn validate_chunk_size(chunk_size: usize) -> Result<()> {
    if chunk_size == 0 || chunk_size > MAX_PLAIN_CHUNK_SIZE {
        return Err(Error::InvalidArgument("chunk size must be in 1..=2 MiB"));
    }
    Ok(())
}

fn validate_file_aad(aad: Option<&[u8]>, maximum: usize) -> Result<()> {
    if aad.is_some_and(|value| value.len() > maximum) {
        return Err(Error::Limit("file AAD too large"));
    }
    Ok(())
}

fn validate_record_fields(flags: u8, ciphertext_length: usize) -> Result<()> {
    if flags & !RECORD_FLAGS_MASK != 0
        || ciphertext_length == 0
        || ciphertext_length > MAX_RECORD_CIPHERTEXT_LEN
    {
        return Err(Error::InvalidArgument("invalid record fields"));
    }
    Ok(())
}

fn expected_v3_record_count(plaintext_length: u64, chunk_size: usize) -> Result<u64> {
    validate_chunk_size(chunk_size)?;
    if plaintext_length == 0 {
        return Ok(1);
    }
    plaintext_length
        .checked_add(chunk_size as u64 - 1)
        .map(|value| value / chunk_size as u64)
        .ok_or(Error::Limit("record count overflow"))
}

fn read_exact_vec(reader: &mut impl Read, length: usize) -> Result<Vec<u8>> {
    let mut output = vec![0u8; length];
    reader.read_exact(&mut output)?;
    Ok(output)
}

fn read_exact_array<const N: usize, R: Read>(reader: &mut R) -> Result<[u8; N]> {
    let mut output = [0u8; N];
    reader.read_exact(&mut output)?;
    Ok(output)
}

fn ensure_eof(reader: &mut impl Read) -> Result<()> {
    let mut trailing = [0u8; 1];
    if reader.read(&mut trailing)? != 0 {
        return Err(Error::InvalidFormat("data after final record"));
    }
    Ok(())
}

fn u32_from_usize(value: usize) -> Result<u32> {
    u32::try_from(value).map_err(|_| Error::Limit("value exceeds u32"))
}

fn check_output_limit(value: u64, limit: u64) -> Result<()> {
    if value > limit {
        return Err(Error::Limit("output exceeds configured limit"));
    }
    Ok(())
}
