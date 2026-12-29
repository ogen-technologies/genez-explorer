use std::{
    fmt,
    fs::{self, File},
    io::{BufReader, BufWriter, Cursor, Read, Write},
    path::Path,
};

use zeroize::Zeroize;

use crate::{Error, GenCypher, Result, SUITE_ID, VERSION};

const FILE_MAGIC: &[u8; 4] = b"XGF3";
const FILE_FORMAT_VERSION: u8 = 3;
const FILE_HEADER_LEN: usize = 64;
const FILE_NONCE_LEN: usize = 32;
const FILE_HEADER_ENTROPY_LEN: usize = 20;
const MANIFEST_PLAINTEXT_LEN: usize = 24;
const MANIFEST_MAGIC: &[u8; 4] = b"XGM3";
const RECORD_FLAG_LAST: u8 = 1;
const RECORD_FLAGS_MASK: u8 = RECORD_FLAG_LAST;
const RECORD_HEADER_LEN: usize = 13;
const LEGACY_RECORD_HEADER_LEN: usize = 5;
const SAFE_DEFAULT_CHUNK_SIZE: usize = 2 * 1024;
const MAX_PLAIN_CHUNK_SIZE: usize = 2 * 1024 * 1024;
const MAX_RECORD_CIPHERTEXT_LEN: usize = 16 * 1024 * 1024;
const MAX_FILE_AAD_LEN_V3: usize = 60 * 1024;
const MAX_CYPHER_AAD_LEN: usize = 64 * 1024;
const MAX_JS_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const FILE_AAD_DOMAIN_V3: &[u8] = b"xgen:file-record:v3:symmetric-v3";
const FILE_MANIFEST_AAD_DOMAIN_V3: &[u8] = b"xgen:file-manifest:v3:symmetric-v3";
const FILE_AAD_DOMAIN_V1: &[u8] = b"xgen:file-record:v1";

/// Format selection for file decryption.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DecodeFormat {
    /// Require the authenticated `XGF3` container.
    #[default]
    V3,
    /// Require the legacy unversioned Node stream container.
    LegacyV1,
    /// Route by `XGF3` magic; all other inputs are treated as legacy v1.
    Auto,
}

/// Options shared by the Rust file-container APIs.
#[derive(Clone, Copy)]
pub struct FileOptions<'a> {
    /// Plaintext record size. The default is 2 KiB, subject to the key profile work budget.
    pub chunk_size: usize,
    /// Optional file-level authenticated data.
    pub aad: Option<&'a [u8]>,
    /// Maximum bytes the operation may write.
    pub max_output_bytes: u64,
    /// Decode routing policy; ignored by encode functions.
    pub decode_format: DecodeFormat,
}

impl fmt::Debug for FileOptions<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FileOptions")
            .field("chunk_size", &self.chunk_size)
            .field("aad_len", &self.aad.map(<[u8]>::len))
            .field("max_output_bytes", &self.max_output_bytes)
            .field("decode_format", &self.decode_format)
            .finish()
    }
}

impl Default for FileOptions<'_> {
    fn default() -> Self {
        Self {
            chunk_size: SAFE_DEFAULT_CHUNK_SIZE,
            aad: None,
            max_output_bytes: u64::MAX,
            decode_format: DecodeFormat::V3,
        }
    }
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
    pub const FILE_FORMAT_VERSION: u8 = FILE_FORMAT_VERSION;
    pub const SYMMETRIC_VERSION: u8 = VERSION;
    pub const SYMMETRIC_SUITE_ID: u16 = SUITE_ID;
    pub const SAFE_DEFAULT_PLAIN_CHUNK_SIZE: usize = SAFE_DEFAULT_CHUNK_SIZE;
    pub const MAX_PLAIN_CHUNK_SIZE: usize = MAX_PLAIN_CHUNK_SIZE;
    pub const MAX_FILE_AAD_LEN: usize = MAX_FILE_AAD_LEN_V3;

    #[must_use]
    pub const fn new(cipher: &'a GenCypher) -> Self {
        Self { cipher }
    }

    /// Encodes one `XGF3` container without buffering the whole file.
    ///
    /// # Errors
    ///
    /// Returns an error on invalid limits/options, short input, output failure, or a
    /// cryptographic failure from the underlying cipher.
    #[allow(clippy::too_many_lines)]
    pub fn encode_v3<R: Read, W: Write>(
        &self,
        reader: &mut R,
        writer: &mut W,
        plaintext_length: u64,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        validate_chunk_size(options.chunk_size)?;
        validate_file_aad(options.aad, MAX_FILE_AAD_LEN_V3)?;
        if plaintext_length > MAX_JS_SAFE_INTEGER {
            return Err(Error::Limit(
                "plaintext length exceeds JavaScript's safe integer range",
            ));
        }

        let mut file_nonce = random_bytes(FILE_NONCE_LEN)?;
        let mut header_entropy = random_bytes(FILE_HEADER_ENTROPY_LEN)?;
        let mut header = build_v3_header(&file_nonce, &header_entropy);
        let record_count = expected_v3_record_count(plaintext_length, options.chunk_size)?;
        let mut manifest = build_v3_manifest(options.chunk_size, plaintext_length, record_count)?;
        let mut manifest_aad = make_v3_manifest_aad(&header, options.aad.unwrap_or_default())?;
        let mut encrypted_manifest = self.cipher.encode(&manifest, Some(&manifest_aad))?;
        manifest.zeroize();
        manifest_aad.zeroize();
        if encrypted_manifest.is_empty() || encrypted_manifest.len() > MAX_RECORD_CIPHERTEXT_LEN {
            return Err(Error::Limit("invalid encrypted manifest length"));
        }

        // Match the JS safety property: encrypt the first record before any bytes are emitted.
        let first_plaintext_length =
            usize::try_from(plaintext_length.min(options.chunk_size as u64))
                .map_err(|_| Error::Limit("first record length overflow"))?;
        let mut first_plaintext = read_exact_vec(reader, first_plaintext_length)?;
        let first_flags = if record_count == 1 {
            RECORD_FLAG_LAST
        } else {
            0
        };
        let (mut first_header, mut first_ciphertext) = self.encrypt_v3_record(
            &first_plaintext,
            &header,
            &encrypted_manifest,
            0,
            first_flags,
            options.aad.unwrap_or_default(),
        )?;
        first_plaintext.zeroize();

        let initial_length = checked_sum(&[
            header.len(),
            4,
            encrypted_manifest.len(),
            first_header.len(),
            first_ciphertext.len(),
        ])?;
        check_output_limit(initial_length as u64, options.max_output_bytes)?;
        writer.write_all(&header)?;
        writer.write_all(&u32_from_usize(encrypted_manifest.len())?.to_be_bytes())?;
        writer.write_all(&encrypted_manifest)?;
        writer.write_all(&first_header)?;
        writer.write_all(&first_ciphertext)?;
        let mut output_bytes = initial_length as u64;
        first_header.zeroize();
        first_ciphertext.zeroize();

        let mut input_bytes = first_plaintext_length as u64;
        let mut record_index = 1u64;
        while record_index < record_count {
            let remaining = plaintext_length
                .checked_sub(input_bytes)
                .ok_or(Error::Crypto("file encode input underflow"))?;
            let plaintext_record_length = usize::try_from(remaining.min(options.chunk_size as u64))
                .map_err(|_| Error::Limit("record length overflow"))?;
            let mut plaintext = read_exact_vec(reader, plaintext_record_length)?;
            let flags = if record_index + 1 == record_count {
                RECORD_FLAG_LAST
            } else {
                0
            };
            let (mut record_header, mut ciphertext) = self.encrypt_v3_record(
                &plaintext,
                &header,
                &encrypted_manifest,
                record_index,
                flags,
                options.aad.unwrap_or_default(),
            )?;
            plaintext.zeroize();
            let record_output_length = record_header
                .len()
                .checked_add(ciphertext.len())
                .ok_or(Error::Limit("record output length overflow"))?;
            output_bytes = output_bytes
                .checked_add(record_output_length as u64)
                .ok_or(Error::Limit("file output length overflow"))?;
            check_output_limit(output_bytes, options.max_output_bytes)?;
            writer.write_all(&record_header)?;
            writer.write_all(&ciphertext)?;
            record_header.zeroize();
            ciphertext.zeroize();
            input_bytes = input_bytes
                .checked_add(plaintext_record_length as u64)
                .ok_or(Error::Limit("file input length overflow"))?;
            record_index += 1;
        }

        if input_bytes != plaintext_length {
            return Err(Error::Crypto("file encoding terminal length mismatch"));
        }
        ensure_eof(reader)?;
        writer.flush()?;
        file_nonce.zeroize();
        header_entropy.zeroize();
        header.zeroize();
        encrypted_manifest.zeroize();
        Ok(FileStats {
            input_bytes: plaintext_length,
            output_bytes,
            records: record_count,
            file_format_version: FILE_FORMAT_VERSION,
            plaintext_chunk_size: Some(options.chunk_size),
        })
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

    /// Encodes the legacy unversioned record stream used by `GenCypherStream`.
    ///
    /// # Errors
    ///
    /// Returns an error on invalid limits/options, short input, output failure, or a
    /// cryptographic failure from the underlying cipher.
    pub fn encode_legacy_v1<R: Read, W: Write>(
        &self,
        reader: &mut R,
        writer: &mut W,
        plaintext_length: u64,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        validate_chunk_size(options.chunk_size)?;
        validate_file_aad(options.aad, max_legacy_file_aad_len())?;
        if plaintext_length > MAX_JS_SAFE_INTEGER {
            return Err(Error::Limit(
                "plaintext length exceeds JavaScript's safe integer range",
            ));
        }
        let mut nonce = random_bytes(FILE_NONCE_LEN)?;
        check_output_limit(FILE_NONCE_LEN as u64, options.max_output_bytes)?;
        writer.write_all(&nonce)?;
        let record_count = plaintext_length / options.chunk_size as u64 + 1;
        let full_records = plaintext_length / options.chunk_size as u64;
        let final_length = usize::try_from(plaintext_length % options.chunk_size as u64)
            .map_err(|_| Error::Limit("legacy final record length overflow"))?;
        let mut input_bytes = 0u64;
        let mut output_bytes = FILE_NONCE_LEN as u64;
        for record_index in 0..record_count {
            let is_last = record_index == record_count - 1;
            let length = if record_index < full_records {
                options.chunk_size
            } else {
                final_length
            };
            let flags = if is_last { RECORD_FLAG_LAST } else { 0 };
            let mut plaintext = read_exact_vec(reader, length)?;
            let mut aad = make_legacy_record_aad(
                &nonce,
                record_index,
                flags,
                options.aad.unwrap_or_default(),
            )?;
            let mut ciphertext = self.cipher.encode(&plaintext, Some(&aad))?;
            plaintext.zeroize();
            aad.zeroize();
            if ciphertext.is_empty() || ciphertext.len() > MAX_RECORD_CIPHERTEXT_LEN {
                return Err(Error::Limit("invalid legacy record length"));
            }
            let mut record_header = [0u8; LEGACY_RECORD_HEADER_LEN];
            record_header[0] = flags;
            record_header[1..].copy_from_slice(&u32_from_usize(ciphertext.len())?.to_be_bytes());
            let record_output_length = record_header.len() + ciphertext.len();
            output_bytes = output_bytes
                .checked_add(record_output_length as u64)
                .ok_or(Error::Limit("legacy output length overflow"))?;
            check_output_limit(output_bytes, options.max_output_bytes)?;
            writer.write_all(&record_header)?;
            writer.write_all(&ciphertext)?;
            record_header.zeroize();
            ciphertext.zeroize();
            input_bytes += length as u64;
        }
        if input_bytes != plaintext_length {
            return Err(Error::Crypto("legacy encode terminal length mismatch"));
        }
        ensure_eof(reader)?;
        writer.flush()?;
        nonce.zeroize();
        Ok(FileStats {
            input_bytes,
            output_bytes,
            records: record_count,
            file_format_version: 1,
            plaintext_chunk_size: Some(options.chunk_size),
        })
    }

    /// Decodes the legacy unversioned record stream.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed or unauthenticated data, exceeded limits, or I/O failure.
    pub fn decode_legacy_v1<R: Read, W: Write>(
        &self,
        reader: &mut R,
        writer: &mut W,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        validate_file_aad(options.aad, max_legacy_file_aad_len())?;
        let mut nonce = read_exact_array::<FILE_NONCE_LEN, _>(reader)?;
        let mut input_bytes = FILE_NONCE_LEN as u64;
        let mut output_bytes = 0u64;
        let mut record_index = 0u64;
        loop {
            let mut record_header = read_exact_array::<LEGACY_RECORD_HEADER_LEN, _>(reader)?;
            input_bytes += LEGACY_RECORD_HEADER_LEN as u64;
            let flags = record_header[0];
            if flags & !RECORD_FLAGS_MASK != 0 {
                return Err(Error::InvalidFormat("unsupported legacy record flags"));
            }
            let ciphertext_length = u32::from_be_bytes([
                record_header[1],
                record_header[2],
                record_header[3],
                record_header[4],
            ]) as usize;
            if ciphertext_length == 0 || ciphertext_length > MAX_RECORD_CIPHERTEXT_LEN {
                return Err(Error::InvalidFormat("invalid legacy record length"));
            }
            let mut ciphertext = read_exact_vec(reader, ciphertext_length)?;
            input_bytes = input_bytes
                .checked_add(ciphertext_length as u64)
                .ok_or(Error::Limit("legacy input length overflow"))?;
            let mut aad = make_legacy_record_aad(
                &nonce,
                record_index,
                flags,
                options.aad.unwrap_or_default(),
            )?;
            let mut plaintext = self.cipher.decode(&ciphertext, Some(&aad))?;
            aad.zeroize();
            ciphertext.zeroize();
            record_header.zeroize();
            output_bytes = output_bytes
                .checked_add(plaintext.len() as u64)
                .ok_or(Error::Limit("legacy output length overflow"))?;
            check_output_limit(output_bytes, options.max_output_bytes)?;
            if !plaintext.is_empty() {
                writer.write_all(&plaintext)?;
            }
            plaintext.zeroize();
            record_index += 1;
            if flags & RECORD_FLAG_LAST != 0 {
                break;
            }
        }
        ensure_eof(reader)?;
        writer.flush()?;
        nonce.zeroize();
        Ok(FileStats {
            input_bytes,
            output_bytes,
            records: record_index,
            file_format_version: 1,
            plaintext_chunk_size: None,
        })
    }

    /// Decodes v3, legacy v1, or auto-routes according to `options.decode_format`.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed or unauthenticated data, exceeded limits, or I/O failure.
    pub fn decode<R: Read, W: Write>(
        &self,
        reader: &mut R,
        writer: &mut W,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        match options.decode_format {
            DecodeFormat::V3 => self.decode_v3(reader, writer, options),
            DecodeFormat::LegacyV1 => self.decode_legacy_v1(reader, writer, options),
            DecodeFormat::Auto => {
                let prefix = read_exact_array::<4, _>(reader)?;
                let mut chained = Cursor::new(prefix).chain(reader);
                if &prefix == FILE_MAGIC {
                    self.decode_v3(&mut chained, writer, options)
                } else {
                    self.decode_legacy_v1(&mut chained, writer, options)
                }
            }
        }
    }

    /// Convenience in-memory `XGF3` encoder.
    ///
    /// # Errors
    ///
    /// Returns the same validation, limit, I/O, and cryptographic errors as [`Self::encode_v3`].
    pub fn encode_v3_bytes(&self, plaintext: &[u8], options: FileOptions<'_>) -> Result<Vec<u8>> {
        let mut reader = Cursor::new(plaintext);
        let mut output = Vec::new();
        self.encode_v3(&mut reader, &mut output, plaintext.len() as u64, options)?;
        Ok(output)
    }

    /// Convenience in-memory file decoder honoring `decode_format`.
    ///
    /// # Errors
    ///
    /// Returns the same validation, limit, I/O, and authentication errors as [`Self::decode`].
    pub fn decode_bytes(&self, input: &[u8], options: FileOptions<'_>) -> Result<Vec<u8>> {
        let mut reader = Cursor::new(input);
        let mut output = Vec::new();
        self.decode(&mut reader, &mut output, options)?;
        Ok(output)
    }

    /// Convenience path-to-path `XGF3` encoder.
    ///
    /// # Errors
    ///
    /// Returns an error if a path cannot be accessed or [`Self::encode_v3`] fails.
    pub fn encode_v3_file(
        &self,
        input: impl AsRef<Path>,
        output: impl AsRef<Path>,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        let input = input.as_ref();
        let output = output.as_ref();
        ensure_distinct_paths(input, output)?;
        let input_file = File::open(input)?;
        let plaintext_length = input_file.metadata()?.len();
        let output_file = File::create(output)?;
        self.encode_v3(
            &mut BufReader::new(input_file),
            &mut BufWriter::new(output_file),
            plaintext_length,
            options,
        )
    }

    /// Convenience path-to-path decoder honoring `decode_format`.
    ///
    /// # Errors
    ///
    /// Returns an error if a path cannot be accessed or [`Self::decode`] fails.
    pub fn decode_file(
        &self,
        input: impl AsRef<Path>,
        output: impl AsRef<Path>,
        options: FileOptions<'_>,
    ) -> Result<FileStats> {
        let input = input.as_ref();
        let output = output.as_ref();
        ensure_distinct_paths(input, output)?;
        let input_file = File::open(input)?;
        let output_file = File::create(output)?;
        self.decode(
            &mut BufReader::new(input_file),
            &mut BufWriter::new(output_file),
            options,
        )
    }

    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn encrypt_v3_record(
        &self,
        plaintext: &[u8],
        header: &[u8],
        encrypted_manifest: &[u8],
        index: u64,
        flags: u8,
        file_aad: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut aad = make_v3_record_aad(
            header,
            encrypted_manifest,
            index,
            flags,
            plaintext.len(),
            file_aad,
        )?;
        let ciphertext = self.cipher.encode(plaintext, Some(&aad))?;
        aad.zeroize();
        if ciphertext.is_empty() || ciphertext.len() > MAX_RECORD_CIPHERTEXT_LEN {
            return Err(Error::Limit("invalid encrypted record length"));
        }
        let record_header = build_v3_record_header(flags, index, ciphertext.len())?;
        Ok((record_header, ciphertext))
    }
}

fn ensure_distinct_paths(input: &Path, output: &Path) -> Result<()> {
    let same_spelling = input == output;
    let same_existing_file = match (fs::canonicalize(input), fs::canonicalize(output)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    };
    if same_spelling || same_existing_file {
        return Err(Error::InvalidArgument(
            "input and output paths must identify different files",
        ));
    }
    Ok(())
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

fn build_v3_header(file_nonce: &[u8], header_entropy: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(FILE_HEADER_LEN);
    output.extend_from_slice(FILE_MAGIC);
    output.push(FILE_FORMAT_VERSION);
    output.push(VERSION);
    output.extend_from_slice(&SUITE_ID.to_be_bytes());
    output.extend_from_slice(&0u16.to_be_bytes());
    output.extend_from_slice(&64u16.to_be_bytes());
    output.extend_from_slice(file_nonce);
    output.extend_from_slice(header_entropy);
    debug_assert_eq!(output.len(), FILE_HEADER_LEN);
    output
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

fn build_v3_manifest(chunk_size: usize, length: u64, record_count: u64) -> Result<Vec<u8>> {
    validate_chunk_size(chunk_size)?;
    let mut output = Vec::with_capacity(MANIFEST_PLAINTEXT_LEN);
    output.extend_from_slice(MANIFEST_MAGIC);
    output.extend_from_slice(&u32_from_usize(chunk_size)?.to_be_bytes());
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(&record_count.to_be_bytes());
    debug_assert_eq!(output.len(), MANIFEST_PLAINTEXT_LEN);
    Ok(output)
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

fn build_v3_record_header(flags: u8, index: u64, ciphertext_length: usize) -> Result<Vec<u8>> {
    validate_record_fields(flags, ciphertext_length)?;
    let mut output = Vec::with_capacity(RECORD_HEADER_LEN);
    output.push(flags);
    output.extend_from_slice(&index.to_be_bytes());
    output.extend_from_slice(&u32_from_usize(ciphertext_length)?.to_be_bytes());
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

fn make_legacy_record_aad(nonce: &[u8], index: u64, flags: u8, file_aad: &[u8]) -> Result<Vec<u8>> {
    if nonce.len() != FILE_NONCE_LEN || flags & !RECORD_FLAGS_MASK != 0 {
        return Err(Error::InvalidArgument("invalid legacy record AAD inputs"));
    }
    let index_bytes = index.to_be_bytes();
    let flag_bytes = [flags];
    let output = if file_aad.is_empty() {
        pae_be(&[FILE_AAD_DOMAIN_V1, nonce, &index_bytes, &flag_bytes])?
    } else {
        pae_be(&[
            FILE_AAD_DOMAIN_V1,
            nonce,
            &index_bytes,
            &flag_bytes,
            file_aad,
        ])?
    };
    if output.len() > MAX_CYPHER_AAD_LEN {
        return Err(Error::Limit("legacy record AAD exceeds symmetric limit"));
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

fn max_legacy_file_aad_len() -> usize {
    let fixed = 8 + 8 + FILE_AAD_DOMAIN_V1.len() + 8 + FILE_NONCE_LEN + 8 + 8 + 8 + 1 + 8;
    MAX_CYPHER_AAD_LEN - fixed
}

fn random_bytes(length: usize) -> Result<Vec<u8>> {
    let mut output = vec![0u8; length];
    getrandom::fill(&mut output).map_err(|_| Error::Crypto("secure random source unavailable"))?;
    Ok(output)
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

fn checked_sum(values: &[usize]) -> Result<usize> {
    values.iter().try_fold(0usize, |sum, value| {
        sum.checked_add(*value)
            .ok_or(Error::Limit("length overflow"))
    })
}

fn check_output_limit(value: u64, limit: u64) -> Result<()> {
    if value > limit {
        return Err(Error::Limit("output exceeds configured limit"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SymmetricOptions;

    fn cipher() -> GenCypher {
        let master: Vec<u8> = (1..=64).collect();
        GenCypher::new(&master, &[], SymmetricOptions::default()).unwrap()
    }

    #[test]
    fn xgf3_roundtrip_including_empty_input() {
        let cipher = cipher();
        let files = FileCipher::new(&cipher);
        for length in [0usize, 1, 63, 64, 65, 129] {
            let input: Vec<u8> = (0..length)
                .map(|index| (index * 17).to_le_bytes()[0])
                .collect();
            let options = FileOptions {
                chunk_size: 64,
                aad: Some(b"file-aad"),
                ..FileOptions::default()
            };
            let encoded = files.encode_v3_bytes(&input, options).unwrap();
            assert_eq!(&encoded[..4], FILE_MAGIC);
            assert_eq!(files.decode_bytes(&encoded, options).unwrap(), input);
        }
    }

    #[test]
    fn legacy_roundtrip_preserves_final_empty_record() {
        let cipher = cipher();
        let files = FileCipher::new(&cipher);
        let input: Vec<u8> = (0u8..64).collect();
        let options = FileOptions {
            chunk_size: 64,
            decode_format: DecodeFormat::LegacyV1,
            ..FileOptions::default()
        };
        let mut encoded = Vec::new();
        let stats = files
            .encode_legacy_v1(
                &mut Cursor::new(&input),
                &mut encoded,
                input.len() as u64,
                options,
            )
            .unwrap();
        assert_eq!(stats.records, 2);
        assert_eq!(files.decode_bytes(&encoded, options).unwrap(), input);
    }
}
