//! Pure-Rust streaming POSIX CPIO (`newc` `070701` + `odc` `070707`) over gzip
//! archive writer and hardened security-first extractor for AirDrop `/Upload`
//! (`specs/adapters.md` §5.3 & §6.4).

use std::io::{self, Read, Write};

use dazzdrop_core::{sanitize_relative_path, CoreError, CoreResult, ErrorCode};
use flate2::write::GzEncoder;
use flate2::{Compression, Crc, Decompress, FlushDecompress, Status};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::airdrop::protocol::AIRDROP_MAX_ARCHIVE_ITEMS;
use crate::airdrop::server::AirDropUploadSink;

/// POSIX file type bitmask (`S_IFMT`).
const S_IFMT: u32 = 0o170000;
/// POSIX directory mode bit (`S_IFDIR`).
const S_IFDIR: u32 = 0o040000;
/// POSIX regular file mode bit (`S_IFREG`).
const S_IFREG: u32 = 0o100000;
/// POSIX symbolic link mode bit (`S_IFLNK`).
const S_IFLNK: u32 = 0o120000;

/// Default mode written for directory entries (`0o040755`).
pub const CPIO_DIR_MODE: u32 = 0o040755;
/// Default mode written for regular file entries (`0o100644`).
pub const CPIO_FILE_MODE: u32 = 0o100644;

/// Maximum single entry pathname length accepted during extraction (`4 KiB`).
const MAX_CPIO_NAME_BYTES: usize = 4096;

/// Streaming buffer chunk size (`64 KiB`).
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Compressed input read chunk size (`16 KiB`).
const GZIP_IN_CHUNK_BYTES: usize = 16 * 1024;

/// Bounded single-step inflate buffer (`32 KiB`) so gzip bombs cannot spike RAM.
const GZIP_OUT_CHUNK_BYTES: usize = 32 * 1024;

/// Maximum total uncompressed size default (`16 GiB`).
const DEFAULT_MAX_UNCOMPRESSED_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Metadata recorded for each directory or regular file extracted from a CPIO archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpioEntryMeta {
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub mode: u32,
}

/// Hard safety limits enforced while streaming-extracting a CPIO-gzip archive
/// (protects against entry floods and gzip decompression bombs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpioExtractLimits {
    pub max_entries: usize,
    pub max_total_uncompressed_bytes: u64,
    pub max_single_file_bytes: u64,
}

impl Default for CpioExtractLimits {
    fn default() -> Self {
        Self {
            max_entries: AIRDROP_MAX_ARCHIVE_ITEMS,
            max_total_uncompressed_bytes: DEFAULT_MAX_UNCOMPRESSED_BYTES,
            max_single_file_bytes: DEFAULT_MAX_UNCOMPRESSED_BYTES,
        }
    }
}

/// Pure-Rust streaming CPIO `newc` (`070701`) + gzip archive writer.
///
/// Normalizes every entry path through [`dazzdrop_core::sanitize_relative_path`]
/// before writing and emits the canonical `TRAILER!!!` terminator on [`Self::finish`].
pub struct CpioArchiveWriter<W: Write> {
    encoder: Box<GzEncoder<W>>,
    next_ino: u32,
}

impl<W: Write> CpioArchiveWriter<W> {
    /// Creates a new [`CpioArchiveWriter`] compressing into `writer` with default
    /// pure-Rust gzip compression.
    pub fn new(writer: W) -> Self {
        Self {
            encoder: Box::new(GzEncoder::new(writer, Compression::default())),
            next_ino: 1,
        }
    }

    /// Writes a directory entry (`0o040755`) after validating `relative_path`.
    pub fn write_directory(&mut self, relative_path: &str) -> CoreResult<()> {
        let clean = sanitize_relative_path(relative_path)?;
        let ino = self.alloc_ino();
        write_newc_header(&mut self.encoder, ino, CPIO_DIR_MODE, 2, 0, &clean)
    }

    /// Writes a regular file entry (`0o100644`) from an in-memory slice after
    /// validating `relative_path`.
    pub fn write_file_bytes(&mut self, relative_path: &str, data: &[u8]) -> CoreResult<()> {
        self.begin_file(relative_path, data.len() as u64)?;
        self.write_file_chunk(data)?;
        self.end_file(data.len() as u64)
    }

    /// Streams a regular file entry (`0o100644`) of exact `size_bytes` from `reader`
    /// in fixed chunks without buffering the entire file in memory.
    pub fn write_file_reader<R: Read>(
        &mut self,
        relative_path: &str,
        size_bytes: u64,
        reader: &mut R,
    ) -> CoreResult<()> {
        self.begin_file(relative_path, size_bytes)?;
        let mut remaining = size_bytes;
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        while remaining > 0 {
            let want = (remaining as usize).min(buf.len());
            let n = reader.read(&mut buf[..want]).map_err(|e| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed reading file data for CPIO entry '{relative_path}': {e}"),
                )
            })?;
            if n == 0 {
                return Err(CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    format!(
                        "unexpected EOF reading '{relative_path}': expected {size_bytes} bytes, {} short",
                        remaining
                    ),
                ));
            }
            self.write_file_chunk(&buf[..n])?;
            remaining -= n as u64;
        }
        self.end_file(size_bytes)
    }

    /// Begins streaming a regular file entry header (paired with [`Self::write_file_chunk`]
    /// and [`Self::end_file`]).
    pub(crate) fn begin_file(&mut self, relative_path: &str, size_bytes: u64) -> CoreResult<()> {
        let clean = sanitize_relative_path(relative_path)?;
        if size_bytes > u32::MAX as u64 {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!(
                    "CPIO newc file '{clean}' size {size_bytes} exceeds 4 GiB header field limit"
                ),
            ));
        }
        let ino = self.alloc_ino();
        write_newc_header(
            &mut self.encoder,
            ino,
            CPIO_FILE_MODE,
            1,
            size_bytes,
            &clean,
        )
    }

    /// Writes a chunk of raw file payload bytes for the active file entry.
    pub(crate) fn write_file_chunk(&mut self, chunk: &[u8]) -> CoreResult<()> {
        if !chunk.is_empty() {
            self.encoder.write_all(chunk).map_err(io_write_err)?;
        }
        Ok(())
    }

    /// Emits 4-byte `newc` alignment padding after the active file's payload bytes.
    pub(crate) fn end_file(&mut self, size_bytes: u64) -> CoreResult<()> {
        let pad = pad4_len(size_bytes as usize);
        if pad > 0 {
            self.encoder
                .write_all(&[0u8; 3][..pad])
                .map_err(io_write_err)?;
        }
        Ok(())
    }

    /// Mutable access to the underlying sink (used by streaming HTTP chunked uploads
    /// to drain compressed bytes as they are emitted).
    pub(crate) fn get_mut(&mut self) -> &mut W {
        self.encoder.get_mut()
    }

    /// Appends the canonical `TRAILER!!!` record and finalizes the gzip stream,
    /// returning the inner writer.
    pub fn finish(mut self) -> CoreResult<W> {
        write_newc_header(&mut self.encoder, 0, 0, 1, 0, "TRAILER!!!")?;
        self.encoder.finish().map_err(io_write_err)
    }

    fn alloc_ino(&mut self) -> u32 {
        let ino = self.next_ino;
        self.next_ino = self.next_ino.wrapping_add(1).max(1);
        ino
    }
}

fn write_newc_header<W: Write>(
    writer: &mut W,
    ino: u32,
    mode: u32,
    nlink: u32,
    filesize: u64,
    name: &str,
) -> CoreResult<()> {
    let name_bytes = name.as_bytes();
    let namesize = name_bytes.len() + 1;
    let header = format!(
        "070701{ino:08x}{mode:08x}{uid:08x}{gid:08x}{nlink:08x}{mtime:08x}{filesize:08x}{devmaj:08x}{devmin:08x}{rdevmaj:08x}{rdevmin:08x}{namesize:08x}{check:08x}",
        uid = 0u32,
        gid = 0u32,
        mtime = 0u32,
        devmaj = 0u32,
        devmin = 0u32,
        rdevmaj = 0u32,
        rdevmin = 0u32,
        check = 0u32,
    );
    debug_assert_eq!(header.len(), 110);
    writer.write_all(header.as_bytes()).map_err(io_write_err)?;
    writer.write_all(name_bytes).map_err(io_write_err)?;
    writer.write_all(&[0u8]).map_err(io_write_err)?;
    let pad = pad4_len(110 + namesize);
    if pad > 0 {
        writer.write_all(&[0u8; 3][..pad]).map_err(io_write_err)?;
    }
    Ok(())
}

/// Writes a single raw POSIX CPIO `odc` (`070707`) entry (uncompressed) into `writer`.
///
/// Primarily useful for interoperability testing against Apple `libarchive` `odc` streams.
pub fn write_odc_entry<W: Write>(
    writer: &mut W,
    ino: u32,
    mode: u32,
    name: &str,
    data: &[u8],
) -> io::Result<()> {
    let name_bytes = name.as_bytes();
    let namesize = name_bytes.len() + 1;
    let filesize = data.len() as u64;
    let header = format!(
        "070707{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{:06o}{:011o}",
        0u32,
        ino & 0o777777,
        mode & 0o777777,
        0u32,
        0u32,
        1u32,
        0u32,
        0u64,
        namesize & 0o777777,
        filesize,
    );
    debug_assert_eq!(header.len(), 76);
    writer.write_all(header.as_bytes())?;
    writer.write_all(name_bytes)?;
    writer.write_all(&[0u8])?;
    writer.write_all(data)?;
    Ok(())
}

/// Streams and extracts a gzip-compressed POSIX CPIO (`070701` `newc` or `070707` `odc`)
/// archive from `reader` directly into `sink` without buffering files in RAM.
///
/// Security guarantees:
/// - Enforces [`CpioExtractLimits`] at both header and decompressed-stream levels
///   (defends against gzip decompression bombs and entry floods).
/// - Strips a single leading `"./"` only, then validates every entry path through
///   [`dazzdrop_core::sanitize_relative_path`].
/// - Immediately rejects symbolic links (`0o120000`) with [`ErrorCode::PathSymlinkRejected`]
///   and special device/FIFO/socket nodes with [`ErrorCode::PathInvalidName`].
pub async fn extract_cpio_gzip_stream<R>(
    reader: R,
    limits: CpioExtractLimits,
    sink: &mut dyn AirDropUploadSink,
) -> CoreResult<Vec<CpioEntryMeta>>
where
    R: AsyncRead + Unpin,
{
    // Allow modest CPIO header/padding overhead on top of `max_total_uncompressed_bytes`,
    // while strictly capping raw decompressed bytes so malformed/bomb streams halt fast.
    let header_slack = (limits.max_entries as u64)
        .saturating_mul(512)
        .clamp(64 * 1024, 32 * 1024 * 1024);
    let raw_stream_limit = limits
        .max_total_uncompressed_bytes
        .saturating_add(header_slack);

    let mut gz = AsyncGzipReader::new(reader, raw_stream_limit);
    let mut entries: Vec<CpioEntryMeta> = Vec::new();
    let mut total_file_bytes: u64 = 0;

    loop {
        let mut magic = [0u8; 6];
        gz.read_exact(&mut magic).await?;

        let (mode, filesize, namesize, pad_4) = match &magic {
            b"070701" | b"070702" => {
                let mut rest = [0u8; 104];
                gz.read_exact(&mut rest).await?;
                let mode = parse_hex_u32(&rest[8..16])?;
                let filesize = parse_hex_u32(&rest[48..56])? as u64;
                let namesize = parse_hex_u32(&rest[88..96])? as usize;
                (mode, filesize, namesize, true)
            }
            b"070707" => {
                let mut rest = [0u8; 70];
                gz.read_exact(&mut rest).await?;
                let mode = parse_octal_u32(&rest[12..18])?;
                let namesize = parse_octal_u32(&rest[53..59])? as usize;
                let filesize = parse_octal_u64(&rest[59..70])?;
                (mode, filesize, namesize, false)
            }
            _ => {
                return Err(CoreError::new(
                    ErrorCode::AdapterProtocolIncompatible,
                    format!(
                        "unsupported or corrupt CPIO header magic {:?}",
                        String::from_utf8_lossy(&magic)
                    ),
                ));
            }
        };

        if namesize == 0 || namesize > MAX_CPIO_NAME_BYTES {
            return Err(CoreError::new(
                ErrorCode::PathInvalidName,
                format!("invalid CPIO pathname length {namesize}"),
            ));
        }

        let mut name_buf = vec![0u8; namesize];
        gz.read_exact(&mut name_buf).await?;
        if pad_4 {
            let name_pad = pad4_len(110 + namesize);
            if name_pad > 0 {
                gz.skip_exact(name_pad as u64).await?;
            }
        }

        let trimmed_name_bytes = name_buf.strip_suffix(&[0u8]).unwrap_or(&name_buf);
        if trimmed_name_bytes.contains(&0u8) {
            return Err(CoreError::new(
                ErrorCode::PathInvalidName,
                "CPIO entry pathname contains embedded NUL byte",
            ));
        }
        let raw_name = std::str::from_utf8(trimmed_name_bytes).map_err(|_| {
            CoreError::new(
                ErrorCode::PathInvalidName,
                "CPIO entry pathname is not valid UTF-8",
            )
        })?;

        if raw_name == "TRAILER!!!" {
            if filesize != 0 {
                return Err(CoreError::new(
                    ErrorCode::AdapterProtocolIncompatible,
                    "CPIO TRAILER!!! entry must have zero size",
                ));
            }
            gz.finish_and_verify().await?;
            return Ok(entries);
        }

        let ftype = mode & S_IFMT;
        if ftype == S_IFLNK {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!("symbolic link entry '{raw_name}' is forbidden in AirDrop archive"),
            ));
        }

        match ftype {
            S_IFDIR => {
                if filesize != 0 {
                    return Err(CoreError::new(
                        ErrorCode::AdapterProtocolIncompatible,
                        format!("CPIO directory entry '{raw_name}' must have zero payload size"),
                    ));
                }
                if raw_name == "." || raw_name == "./" {
                    continue;
                }
                let stripped = strip_single_dot_slash(raw_name);
                let normalized_raw = strip_single_trailing_slash(stripped);
                let clean_path = sanitize_relative_path(normalized_raw)?;

                if entries.len() >= limits.max_entries {
                    return Err(CoreError::new(
                        ErrorCode::ManifestLimitExceeded,
                        format!(
                            "AirDrop archive entry count exceeds limit {}",
                            limits.max_entries
                        ),
                    ));
                }

                sink.on_directory(&clean_path).await?;
                entries.push(CpioEntryMeta {
                    path: clean_path,
                    is_dir: true,
                    size_bytes: 0,
                    mode,
                });
            }
            S_IFREG => {
                let stripped = strip_single_dot_slash(raw_name);
                let clean_path = sanitize_relative_path(stripped)?;

                if entries.len() >= limits.max_entries {
                    return Err(CoreError::new(
                        ErrorCode::ManifestLimitExceeded,
                        format!(
                            "AirDrop archive entry count exceeds limit {}",
                            limits.max_entries
                        ),
                    ));
                }
                if filesize > limits.max_single_file_bytes {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "AirDrop file '{clean_path}' size {filesize} exceeds single-file limit {}",
                            limits.max_single_file_bytes
                        ),
                    ));
                }
                let projected_total = total_file_bytes.checked_add(filesize).ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        "AirDrop archive uncompressed size overflow",
                    )
                })?;
                if projected_total > limits.max_total_uncompressed_bytes {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "AirDrop archive total uncompressed size {projected_total} exceeds limit {}",
                            limits.max_total_uncompressed_bytes
                        ),
                    ));
                }

                sink.on_file_start(&clean_path, filesize).await?;
                let mut remaining = filesize;
                let mut chunk_buf = vec![0u8; STREAM_CHUNK_BYTES];
                while remaining > 0 {
                    let want = (remaining as usize).min(chunk_buf.len());
                    let n = gz.read_some(&mut chunk_buf[..want]).await?;
                    if n == 0 {
                        return Err(CoreError::new(
                            ErrorCode::ConnectionReset,
                            format!(
                                "unexpected EOF inside AirDrop file '{clean_path}' ({remaining} bytes remaining)"
                            ),
                        ));
                    }
                    total_file_bytes = total_file_bytes.saturating_add(n as u64);
                    if total_file_bytes > limits.max_total_uncompressed_bytes {
                        return Err(CoreError::new(
                            ErrorCode::IntegritySizeMismatch,
                            format!(
                                "AirDrop archive decompressed bytes exceeded limit {}",
                                limits.max_total_uncompressed_bytes
                            ),
                        ));
                    }
                    sink.on_file_chunk(&clean_path, &chunk_buf[..n]).await?;
                    remaining -= n as u64;
                }
                sink.on_file_complete(&clean_path).await?;

                if pad_4 {
                    let data_pad = pad4_len(filesize as usize);
                    if data_pad > 0 {
                        gz.skip_exact(data_pad as u64).await?;
                    }
                }

                entries.push(CpioEntryMeta {
                    path: clean_path,
                    is_dir: false,
                    size_bytes: filesize,
                    mode,
                });
            }
            _ => {
                return Err(CoreError::new(
                    ErrorCode::PathInvalidName,
                    format!("unsupported special file mode 0o{mode:o} for CPIO entry '{raw_name}'"),
                ));
            }
        }
    }
}

fn strip_single_dot_slash(raw: &str) -> &str {
    raw.strip_prefix("./").unwrap_or(raw)
}

fn strip_single_trailing_slash(raw: &str) -> &str {
    if raw.len() > 1 && raw.ends_with('/') && !raw.ends_with("//") {
        &raw[..raw.len() - 1]
    } else {
        raw
    }
}

fn pad4_len(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

fn parse_hex_u32(bytes: &[u8]) -> CoreResult<u32> {
    let s = std::str::from_utf8(bytes).map_err(|_| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "non-UTF8 hex field in CPIO newc header",
        )
    })?;
    u32::from_str_radix(s, 16).map_err(|_| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("invalid hex field '{s}' in CPIO newc header"),
        )
    })
}

fn parse_octal_u32(bytes: &[u8]) -> CoreResult<u32> {
    let s = std::str::from_utf8(bytes).map_err(|_| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "non-UTF8 octal field in CPIO odc header",
        )
    })?;
    u32::from_str_radix(s, 8).map_err(|_| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("invalid octal field '{s}' in CPIO odc header"),
        )
    })
}

fn parse_octal_u64(bytes: &[u8]) -> CoreResult<u64> {
    let s = std::str::from_utf8(bytes).map_err(|_| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "non-UTF8 octal field in CPIO odc header",
        )
    })?;
    u64::from_str_radix(s, 8).map_err(|_| {
        CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("invalid octal field '{s}' in CPIO odc header"),
        )
    })
}

fn io_write_err(e: io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::InternalError,
        format!("CPIO gzip writer failed: {e}"),
    )
}

// -----------------------------------------------------------------------------
// Bounded pure-Rust async RFC 1952 gzip streaming decompressor
// -----------------------------------------------------------------------------

enum GzipState {
    StartMember,
    Inflating {
        decompress: Box<Decompress>,
        crc: Crc,
        member_out_bytes: u32,
    },
    Done,
}

struct AsyncGzipReader<R> {
    inner: R,
    in_buf: Vec<u8>,
    in_pos: usize,
    in_eof: bool,
    out_buf: Vec<u8>,
    out_pos: usize,
    read_tmp: Vec<u8>,
    inflate_tmp: Vec<u8>,
    state: GzipState,
    members_seen: usize,
    total_decompressed: u64,
    max_decompressed_bytes: u64,
}

impl<R: AsyncRead + Unpin> AsyncGzipReader<R> {
    fn new(inner: R, max_decompressed_bytes: u64) -> Self {
        Self {
            inner,
            in_buf: Vec::with_capacity(GZIP_IN_CHUNK_BYTES),
            in_pos: 0,
            in_eof: false,
            out_buf: Vec::with_capacity(GZIP_OUT_CHUNK_BYTES),
            out_pos: 0,
            read_tmp: vec![0u8; GZIP_IN_CHUNK_BYTES],
            inflate_tmp: vec![0u8; GZIP_OUT_CHUNK_BYTES],
            state: GzipState::StartMember,
            members_seen: 0,
            total_decompressed: 0,
            max_decompressed_bytes,
        }
    }

    async fn read_exact(&mut self, mut dst: &mut [u8]) -> CoreResult<()> {
        while !dst.is_empty() {
            let n = self.read_some(dst).await?;
            if n == 0 {
                return Err(CoreError::new(
                    ErrorCode::ConnectionReset,
                    "unexpected EOF in gzip-compressed CPIO stream",
                ));
            }
            dst = &mut dst[n..];
        }
        Ok(())
    }

    async fn skip_exact(&mut self, mut count: u64) -> CoreResult<()> {
        let mut scratch = [0u8; 256];
        while count > 0 {
            let want = (count as usize).min(scratch.len());
            self.read_exact(&mut scratch[..want]).await?;
            count -= want as u64;
        }
        Ok(())
    }

    async fn read_some(&mut self, dst: &mut [u8]) -> CoreResult<usize> {
        if dst.is_empty() {
            return Ok(0);
        }

        loop {
            let avail = self.out_buf.len().saturating_sub(self.out_pos);
            if avail > 0 {
                let to_copy = avail.min(dst.len());
                dst[..to_copy].copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + to_copy]);
                self.out_pos += to_copy;
                if self.out_pos >= self.out_buf.len() {
                    self.out_buf.clear();
                    self.out_pos = 0;
                }
                return Ok(to_copy);
            }

            if !self.pump_output().await? {
                return Ok(0);
            }
        }
    }

    /// Finishes verifying the active gzip member trailer (CRC32 + ISIZE) after
    /// `TRAILER!!!` has been parsed.
    async fn finish_and_verify(&mut self) -> CoreResult<()> {
        // Consume any trailing CPIO block padding bytes (up to 64 KiB) until
        // the gzip member reaches StreamEnd and verifies its CRC32 + ISIZE.
        let mut drained = 0usize;
        const MAX_TRAILING_PADDING: usize = 64 * 1024;
        loop {
            if matches!(self.state, GzipState::Done | GzipState::StartMember)
                && self.members_seen > 0
            {
                return Ok(());
            }
            if !self.pump_output().await? {
                return Ok(());
            }
            let avail = self.out_buf.len().saturating_sub(self.out_pos);
            drained = drained.saturating_add(avail);
            self.out_buf.clear();
            self.out_pos = 0;
            if drained > MAX_TRAILING_PADDING {
                return Err(CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    "excessive trailing data after CPIO TRAILER!!!",
                ));
            }
        }
    }

    async fn pump_output(&mut self) -> CoreResult<bool> {
        loop {
            match &mut self.state {
                GzipState::Done => return Ok(false),
                GzipState::StartMember => {
                    if !self.ensure_raw_bytes(1).await? {
                        if self.members_seen == 0 {
                            return Err(CoreError::new(
                                ErrorCode::AdapterProtocolIncompatible,
                                "empty AirDrop upload stream (missing gzip header)",
                            ));
                        }
                        self.state = GzipState::Done;
                        return Ok(false);
                    }
                    self.parse_gzip_header().await?;
                    self.members_seen += 1;
                    self.state = GzipState::Inflating {
                        decompress: Box::new(Decompress::new(false)),
                        crc: Crc::new(),
                        member_out_bytes: 0,
                    };
                }
                GzipState::Inflating { .. } => {
                    if self.in_pos >= self.in_buf.len() {
                        let got = self.fill_raw_input().await?;
                        if got == 0 {
                            return Err(CoreError::new(
                                ErrorCode::ConnectionReset,
                                "truncated gzip stream before deflate end",
                            ));
                        }
                    }

                    let (status, consumed, produced, expected_crc, expected_isize) = {
                        let GzipState::Inflating {
                            decompress,
                            crc,
                            member_out_bytes,
                        } = &mut self.state
                        else {
                            unreachable!();
                        };

                        let before_in = decompress.total_in();
                        let before_out = decompress.total_out();
                        let status = decompress
                            .decompress(
                                &self.in_buf[self.in_pos..],
                                &mut self.inflate_tmp,
                                FlushDecompress::None,
                            )
                            .map_err(|e| {
                                CoreError::new(
                                    ErrorCode::AdapterProtocolIncompatible,
                                    format!("invalid gzip deflate payload: {e}"),
                                )
                            })?;
                        let consumed = (decompress.total_in() - before_in) as usize;
                        let produced = (decompress.total_out() - before_out) as usize;
                        if produced > 0 {
                            crc.update(&self.inflate_tmp[..produced]);
                            *member_out_bytes = member_out_bytes.wrapping_add(produced as u32);
                        }
                        (status, consumed, produced, crc.sum(), *member_out_bytes)
                    };

                    self.in_pos += consumed;
                    if self.in_pos >= self.in_buf.len() {
                        self.in_buf.clear();
                        self.in_pos = 0;
                    }

                    if produced > 0 {
                        self.total_decompressed =
                            self.total_decompressed.saturating_add(produced as u64);
                        if self.total_decompressed > self.max_decompressed_bytes {
                            return Err(CoreError::new(
                                ErrorCode::IntegritySizeMismatch,
                                format!(
                                    "gzip stream decompressed size {} exceeds limit {}",
                                    self.total_decompressed, self.max_decompressed_bytes
                                ),
                            ));
                        }
                        self.out_buf
                            .extend_from_slice(&self.inflate_tmp[..produced]);
                    }

                    if status == Status::StreamEnd {
                        let mut trailer = [0u8; 8];
                        self.read_raw_exact(&mut trailer).await?;
                        let trailer_crc =
                            u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
                        let trailer_isize =
                            u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
                        if trailer_crc != expected_crc {
                            return Err(CoreError::new(
                                ErrorCode::IntegrityHashMismatch,
                                format!(
                                    "gzip CRC32 mismatch: expected 0x{expected_crc:08x}, got 0x{trailer_crc:08x}"
                                ),
                            ));
                        }
                        if trailer_isize != expected_isize {
                            return Err(CoreError::new(
                                ErrorCode::IntegritySizeMismatch,
                                format!(
                                    "gzip ISIZE mismatch: expected {expected_isize}, got {trailer_isize}"
                                ),
                            ));
                        }
                        self.state = GzipState::StartMember;
                        if produced > 0 {
                            return Ok(true);
                        }
                        continue;
                    }

                    if produced > 0 {
                        return Ok(true);
                    }

                    if consumed == 0 {
                        let got = self.fill_raw_input().await?;
                        if got == 0 {
                            return Err(CoreError::new(
                                ErrorCode::ConnectionReset,
                                "unexpected EOF while inflating gzip payload",
                            ));
                        }
                    }
                }
            }
        }
    }

    async fn parse_gzip_header(&mut self) -> CoreResult<()> {
        let mut hdr = [0u8; 10];
        self.read_raw_exact(&mut hdr).await?;
        if hdr[0] != 0x1f || hdr[1] != 0x8b {
            return Err(CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                "invalid gzip magic bytes in AirDrop upload",
            ));
        }
        if hdr[2] != 8 {
            return Err(CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("unsupported gzip compression method {}", hdr[2]),
            ));
        }
        let flg = hdr[3];
        if (flg & 0xe0) != 0 {
            return Err(CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("invalid reserved gzip header flags 0x{flg:02x}"),
            ));
        }
        // FEXTRA
        if (flg & 0x04) != 0 {
            let mut len_bytes = [0u8; 2];
            self.read_raw_exact(&mut len_bytes).await?;
            let xlen = u16::from_le_bytes(len_bytes) as usize;
            self.skip_raw_exact(xlen).await?;
        }
        // FNAME
        if (flg & 0x08) != 0 {
            self.skip_raw_cstring(4096).await?;
        }
        // FCOMMENT
        if (flg & 0x10) != 0 {
            self.skip_raw_cstring(16_384).await?;
        }
        // FHCRC
        if (flg & 0x02) != 0 {
            self.skip_raw_exact(2).await?;
        }
        Ok(())
    }

    async fn ensure_raw_bytes(&mut self, needed: usize) -> CoreResult<bool> {
        while self.in_buf.len().saturating_sub(self.in_pos) < needed {
            let got = self.fill_raw_input().await?;
            if got == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn read_raw_exact(&mut self, dst: &mut [u8]) -> CoreResult<()> {
        let mut written = 0usize;
        while written < dst.len() {
            let avail = self.in_buf.len().saturating_sub(self.in_pos);
            if avail > 0 {
                let to_copy = avail.min(dst.len() - written);
                dst[written..written + to_copy]
                    .copy_from_slice(&self.in_buf[self.in_pos..self.in_pos + to_copy]);
                self.in_pos += to_copy;
                if self.in_pos >= self.in_buf.len() {
                    self.in_buf.clear();
                    self.in_pos = 0;
                }
                written += to_copy;
            } else {
                let got = self.fill_raw_input().await?;
                if got == 0 {
                    return Err(CoreError::new(
                        ErrorCode::ConnectionReset,
                        "truncated gzip framing in AirDrop upload",
                    ));
                }
            }
        }
        Ok(())
    }

    async fn skip_raw_exact(&mut self, mut count: usize) -> CoreResult<()> {
        let mut buf = [0u8; 512];
        while count > 0 {
            let want = count.min(buf.len());
            self.read_raw_exact(&mut buf[..want]).await?;
            count -= want;
        }
        Ok(())
    }

    async fn skip_raw_cstring(&mut self, max_len: usize) -> CoreResult<()> {
        let mut byte = [0u8; 1];
        for _ in 0..=max_len {
            self.read_raw_exact(&mut byte).await?;
            if byte[0] == 0 {
                return Ok(());
            }
        }
        Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "unterminated string field in gzip header",
        ))
    }

    async fn fill_raw_input(&mut self) -> CoreResult<usize> {
        if self.in_eof {
            return Ok(0);
        }
        if self.in_pos > 0 {
            if self.in_pos >= self.in_buf.len() {
                self.in_buf.clear();
                self.in_pos = 0;
            } else if self.in_pos > 4096 {
                self.in_buf.drain(..self.in_pos);
                self.in_pos = 0;
            }
        }
        let n = self.inner.read(&mut self.read_tmp).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed reading compressed AirDrop upload stream: {e}"),
            )
        })?;
        if n == 0 {
            self.in_eof = true;
            return Ok(0);
        }
        self.in_buf.extend_from_slice(&self.read_tmp[..n]);
        Ok(n)
    }
}
