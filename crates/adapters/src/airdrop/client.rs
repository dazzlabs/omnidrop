//! Pure-Tokio AirDrop HTTPS/HTTP client implementing `/Discover`, `/Ask`, and
//! streaming CPIO-gzip `/Upload` with self-signed TLS SHA-256 fingerprint
//! verification, recursive directory expansion, progress reporting, and
//! bidirectional cancellation (`specs/adapters.md` §5.3).

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dazzdrop_core::{
    sanitize_relative_path, CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind,
};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::airdrop::cpio::CpioArchiveWriter;
use crate::airdrop::protocol::{
    decode_bplist, encode_bplist, extension_to_uti, infer_device_kind_from_model, item_kind_to_uti,
    mime_to_uti, now_timestamp_ms, AirDropAskFileEntry, AirDropAskItemEntry, AirDropAskRequest,
    AirDropAskResponse, AirDropDiscoverRequest, AirDropDiscoverResponse, AirDropEndpoint,
    AirDropPeer, AIRDROP_DEFAULT_FLAGS, AIRDROP_MAX_ARCHIVE_ITEMS, AIRDROP_MAX_PLIST_BYTES,
    AIRDROP_SESSION_HEADER,
};
use crate::airdrop::server::{
    build_airdrop_tls_connector, server_name_for_host, AirDropHttpResponse, AirDropLocalInfo,
    ConnReader, HEADER_DEVICE_KIND, HEADER_ERROR_CODE, HEADER_FLAGS, HEADER_PEER_ID,
};

/// Chunk size (`64 KiB`) used when streaming outgoing file data into the CPIO-gzip archive.
const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// Data source for an outgoing AirDrop transfer item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirDropOutgoingSource {
    /// Streams bytes directly from a file on disk without buffering in RAM.
    FilePath(PathBuf),
    /// Recursively expands a local directory tree into relative CPIO entries.
    DirectoryPath(PathBuf),
    /// Sends an in-memory file byte payload.
    Bytes(Vec<u8>),
    /// Sends an inline UTF-8 text or URL string payload.
    Text(String),
}

/// Outgoing item descriptor submitted to [`AirDropClient::send_transfer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropOutgoingItem {
    pub item_id: String,
    pub kind: ItemKind,
    pub name: String,
    pub mime_type: String,
    pub source: AirDropOutgoingSource,
}

impl AirDropOutgoingItem {
    /// Creates an outgoing file item backed by a local file path.
    pub fn file_from_path(
        item_id: impl Into<String>,
        name: impl Into<String>,
        mime_type: impl Into<String>,
        path: PathBuf,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            kind: ItemKind::File,
            name: name.into(),
            mime_type: mime_type.into(),
            source: AirDropOutgoingSource::FilePath(path),
        }
    }

    /// Creates an outgoing file item backed by an in-memory byte buffer.
    pub fn file_bytes(
        item_id: impl Into<String>,
        name: impl Into<String>,
        mime_type: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            kind: ItemKind::File,
            name: name.into(),
            mime_type: mime_type.into(),
            source: AirDropOutgoingSource::Bytes(bytes),
        }
    }

    /// Creates an outgoing directory item recursively expanded from `path`.
    pub fn directory_from_path(
        item_id: impl Into<String>,
        name: impl Into<String>,
        path: PathBuf,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            kind: ItemKind::Directory,
            name: name.into(),
            mime_type: "inode/directory".to_string(),
            source: AirDropOutgoingSource::DirectoryPath(path),
        }
    }

    /// Creates an outgoing inline UTF-8 text item.
    pub fn text(
        item_id: impl Into<String>,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            kind: ItemKind::Text,
            name: name.into(),
            mime_type: "text/plain".to_string(),
            source: AirDropOutgoingSource::Text(text.into()),
        }
    }

    /// Creates an outgoing URL link item.
    pub fn link(
        item_id: impl Into<String>,
        name: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            kind: ItemKind::Link,
            name: name.into(),
            mime_type: "text/uri-list".to_string(),
            source: AirDropOutgoingSource::Text(url.into()),
        }
    }
}

/// Live streaming progress update emitted by [`AirDropClient::send_transfer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropProgress {
    pub current_path: String,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub files_completed: usize,
    pub total_files: usize,
}

/// Configuration for [`AirDropClient`].
#[derive(Debug, Clone)]
pub struct AirDropClientConfig {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub upload_idle_timeout: Duration,
}

impl Default for AirDropClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            upload_idle_timeout: Duration::from_secs(60),
        }
    }
}

/// Pure-Tokio AirDrop HTTPS/HTTP client.
#[derive(Debug, Clone, Default)]
pub struct AirDropClient {
    config: AirDropClientConfig,
}

trait ClientStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ClientStream for T {}

struct AirDropConnection {
    reader: ConnReader<ReadHalf<Box<dyn ClientStream>>>,
    writer: WriteHalf<Box<dyn ClientStream>>,
    peer_ip: IpAddr,
    observed_cert_fingerprint: Option<String>,
}

enum ArchiveEntry {
    Dir {
        rel_path: String,
    },
    FilePath {
        rel_path: String,
        disk_path: PathBuf,
        size_bytes: u64,
    },
    FileBytes {
        rel_path: String,
        bytes: Vec<u8>,
    },
}

struct PreparedTransfer {
    ask_files: Vec<AirDropAskFileEntry>,
    ask_items: Vec<AirDropAskItemEntry>,
    archive_entries: Vec<ArchiveEntry>,
    total_file_bytes: u64,
    total_files: usize,
}

impl AirDropClient {
    /// Creates an [`AirDropClient`] with default timeouts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an [`AirDropClient`] with explicit timeout configuration.
    pub fn with_config(config: AirDropClientConfig) -> Self {
        Self { config }
    }

    /// Queries an AirDrop peer via `POST /Discover` over HTTPS/HTTP and returns
    /// the verified [`AirDropPeer`] descriptor.
    pub async fn discover_peer(
        &self,
        endpoint: &AirDropEndpoint,
        _local_info: &AirDropLocalInfo,
    ) -> CoreResult<AirDropPeer> {
        let mut conn = self.connect(endpoint).await?;
        let req_bytes = encode_bplist(&AirDropDiscoverRequest::default())?;

        write_fixed_request(
            &mut conn.writer,
            "POST",
            "/Discover",
            &endpoint.host_port(),
            Some("application/octet-stream"),
            &[],
            &req_bytes,
            false,
        )
        .await?;

        let resp = tokio::time::timeout(
            self.config.request_timeout,
            conn.reader.read_response(AIRDROP_MAX_PLIST_BYTES),
        )
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutHandshake,
                "AirDrop /Discover response timed out",
            )
        })??;

        if resp.status != 200 {
            return Err(map_airdrop_http_error(
                resp.status,
                &resp.headers,
                &resp.body,
            ));
        }

        let disc: AirDropDiscoverResponse = decode_bplist(&resp.body)?;
        let peer_id = resp
            .headers
            .get(&HEADER_PEER_ID.to_ascii_lowercase())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                conn.observed_cert_fingerprint
                    .as_deref()
                    .map(|fp| fp.chars().take(12).collect())
            })
            .unwrap_or_else(|| format!("airdrop-{}-{}", conn.peer_ip, endpoint.port));

        let flags = resp
            .headers
            .get(&HEADER_FLAGS.to_ascii_lowercase())
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(AIRDROP_DEFAULT_FLAGS);

        let device_kind = resp
            .headers
            .get(&HEADER_DEVICE_KIND.to_ascii_lowercase())
            .map(|s| parse_device_kind_header(s))
            .unwrap_or_else(|| infer_device_kind_from_model(&disc.receiver_model_name));

        let display_name = if disc.receiver_computer_name.trim().is_empty() {
            format!("AirDrop {peer_id}")
        } else {
            disc.receiver_computer_name
        };
        let model_name = if disc.receiver_model_name.trim().is_empty() {
            "Apple Device".to_string()
        } else {
            disc.receiver_model_name
        };

        Ok(AirDropPeer {
            peer_id,
            display_name,
            model_name,
            device_kind,
            flags,
            ip: conn.peer_ip,
            port: endpoint.port,
            protocol: endpoint.protocol.to_ascii_lowercase(),
            fingerprint: conn
                .observed_cert_fingerprint
                .or_else(|| endpoint.expected_fingerprint.clone()),
            last_seen_at: now_timestamp_ms(),
        })
    }

    /// Executes a full AirDrop transfer (`POST /Ask` followed by streaming
    /// CPIO-gzip `POST /Upload`) supporting files, recursively expanded
    /// directories, UTF-8 text, and URL links with live progress and cancellation.
    pub async fn send_transfer(
        &self,
        endpoint: &AirDropEndpoint,
        local_info: &AirDropLocalInfo,
        items: Vec<AirDropOutgoingItem>,
        mut cancel_rx: watch::Receiver<bool>,
        on_progress: &mut (dyn FnMut(AirDropProgress) + Send),
    ) -> CoreResult<()> {
        if *cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "AirDrop transfer cancelled before start",
            ));
        }

        let prepared = prepare_transfer(items).await?;

        let ask_req = AirDropAskRequest {
            sender_id: local_info.peer_id.clone(),
            sender_computer_name: local_info.display_name.clone(),
            sender_model_name: local_info.model_name.clone(),
            bundle_id: Some("io.dazzlabs.dazzdrop".to_string()),
            convert_media_formats: false,
            files: prepared.ask_files,
            items: prepared.ask_items,
        };
        let ask_body = encode_bplist(&ask_req)?;

        // 1. Connect and send POST /Ask over keep-alive connection.
        let mut conn = self.connect(endpoint).await?;
        write_fixed_request(
            &mut conn.writer,
            "POST",
            "/Ask",
            &endpoint.host_port(),
            Some("application/octet-stream"),
            &[],
            &ask_body,
            true,
        )
        .await?;

        let ask_resp = read_response_cancellable(
            &mut conn.reader,
            &mut cancel_rx,
            self.config.request_timeout,
            AIRDROP_MAX_PLIST_BYTES,
        )
        .await?;

        if ask_resp.status != 200 {
            return Err(map_airdrop_http_error(
                ask_resp.status,
                &ask_resp.headers,
                &ask_resp.body,
            ));
        }

        let _ask_ack: AirDropAskResponse = decode_bplist(&ask_resp.body)?;
        let session_id = ask_resp
            .headers
            .get(&AIRDROP_SESSION_HEADER.to_ascii_lowercase())
            .cloned();

        let server_closed = ask_resp
            .headers
            .get("connection")
            .is_some_and(|v| v.to_ascii_lowercase().contains("close"));

        if *cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "AirDrop transfer cancelled after /Ask acceptance",
            ));
        }

        // Reuse the keep-alive connection unless the server requested Connection: close.
        let mut upload_conn = if server_closed {
            self.connect(endpoint).await?
        } else {
            conn
        };

        // 2. Stream gzip-compressed CPIO archive via chunked POST /Upload.
        let mut extra_headers: Vec<(&str, &str)> = Vec::new();
        if let Some(ref sid) = session_id {
            extra_headers.push((AIRDROP_SESSION_HEADER, sid.as_str()));
        }
        write_chunked_request_head(
            &mut upload_conn.writer,
            "POST",
            "/Upload",
            &endpoint.host_port(),
            Some("application/x-cpio"),
            &extra_headers,
        )
        .await?;

        let stream_res = stream_cpio_gzip_upload(
            &mut upload_conn.writer,
            &prepared.archive_entries,
            prepared.total_file_bytes,
            prepared.total_files,
            &mut cancel_rx,
            self.config.upload_idle_timeout,
            on_progress,
        )
        .await;

        if let Err(err) = stream_res {
            if err.code == ErrorCode::TransferCancelledLocal {
                return Err(err);
            }
            // If writing failed mid-upload (e.g. receiver aborted and sent an HTTP error
            // response before closing), check for a server error response first.
            if err.code == ErrorCode::ConnectionReset {
                if let Ok(Ok(resp)) = tokio::time::timeout(
                    Duration::from_millis(500),
                    upload_conn.reader.read_response(AIRDROP_MAX_PLIST_BYTES),
                )
                .await
                {
                    if resp.status != 200 && resp.status != 204 {
                        return Err(map_airdrop_http_error(
                            resp.status,
                            &resp.headers,
                            &resp.body,
                        ));
                    }
                }
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledRemote,
                    format!("AirDrop upload interrupted by remote peer: {}", err.message),
                ));
            }
            return Err(err);
        }

        let upload_resp = read_response_cancellable(
            &mut upload_conn.reader,
            &mut cancel_rx,
            self.config.upload_idle_timeout,
            AIRDROP_MAX_PLIST_BYTES,
        )
        .await?;

        if upload_resp.status == 200 || upload_resp.status == 204 {
            Ok(())
        } else {
            Err(map_airdrop_http_error(
                upload_resp.status,
                &upload_resp.headers,
                &upload_resp.body,
            ))
        }
    }

    async fn connect(&self, endpoint: &AirDropEndpoint) -> CoreResult<AirDropConnection> {
        let addr_str = endpoint.host_port();
        let tcp = tokio::time::timeout(self.config.connect_timeout, TcpStream::connect(&addr_str))
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutHandshake,
                    format!("timed out connecting to AirDrop peer at {addr_str}"),
                )
            })?
            .map_err(|e| {
                let code = match e.kind() {
                    ErrorKind::ConnectionRefused => ErrorCode::ConnectionRefused,
                    _ => ErrorCode::NetworkUnreachable,
                };
                CoreError::new(
                    code,
                    format!("failed to connect to AirDrop peer at {addr_str}: {e}"),
                )
            })?;
        let _ = tcp.set_nodelay(true);
        let peer_ip = tcp
            .peer_addr()
            .map(|a| a.ip())
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

        if endpoint.is_https() {
            let (connector, observed_slot) =
                build_airdrop_tls_connector(endpoint.expected_fingerprint.clone())?;
            let server_name = server_name_for_host(&endpoint.host);
            let tls_stream = tokio::time::timeout(
                self.config.connect_timeout,
                connector.connect(server_name, tcp),
            )
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutHandshake,
                    format!("AirDrop TLS handshake timed out with {addr_str}"),
                )
            })?
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::AuthHandshakeFailed,
                    format!("AirDrop TLS handshake failed with {addr_str}: {e}"),
                )
            })?;
            let observed_fp = observed_slot.lock().ok().and_then(|g| g.clone());
            let boxed: Box<dyn ClientStream> = Box::new(tls_stream);
            let (read_half, write_half) = tokio::io::split(boxed);
            Ok(AirDropConnection {
                reader: ConnReader::new(read_half),
                writer: write_half,
                peer_ip,
                observed_cert_fingerprint: observed_fp,
            })
        } else {
            let boxed: Box<dyn ClientStream> = Box::new(tcp);
            let (read_half, write_half) = tokio::io::split(boxed);
            Ok(AirDropConnection {
                reader: ConnReader::new(read_half),
                writer: write_half,
                peer_ip,
                observed_cert_fingerprint: None,
            })
        }
    }
}

async fn prepare_transfer(items: Vec<AirDropOutgoingItem>) -> CoreResult<PreparedTransfer> {
    if items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "AirDrop transfer requires at least one item",
        ));
    }

    let mut ask_files = Vec::new();
    let mut ask_items = Vec::new();
    let mut archive_entries = Vec::new();
    let mut total_file_bytes: u64 = 0;
    let mut total_files: usize = 0;

    for item in items {
        match (item.kind, item.source) {
            (ItemKind::Text | ItemKind::Link, AirDropOutgoingSource::Text(content)) => {
                ask_items.push(AirDropAskItemEntry {
                    item_kind: item.kind,
                    uti: item_kind_to_uti(item.kind).to_string(),
                    name: item.name,
                    inline_text: Some(content),
                });
            }
            (ItemKind::File, AirDropOutgoingSource::FilePath(path)) => {
                let rel_path = sanitize_relative_path(&item.name)?;
                let meta = tokio::fs::symlink_metadata(&path).await.map_err(|e| {
                    let code = if e.kind() == ErrorKind::NotFound {
                        ErrorCode::StorageItemNotFound
                    } else {
                        ErrorCode::StorageIoError
                    };
                    CoreError::new(
                        code,
                        format!("failed reading metadata for '{}': {e}", path.display()),
                    )
                })?;
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        format!("refusing to send symbolic link '{}'", path.display()),
                    ));
                }
                if meta.is_dir() {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "expected file for item '{}', found directory '{}'",
                            item.name,
                            path.display()
                        ),
                    ));
                }
                let size_bytes = meta.len();
                let uti = resolve_file_uti(&item.mime_type, &rel_path);
                ask_files.push(AirDropAskFileEntry {
                    file_name: rel_path.clone(),
                    file_type: uti.to_string(),
                    file_bom_path: format!("./{rel_path}"),
                    file_is_directory: false,
                    convert_media_formats: false,
                    file_size: Some(size_bytes),
                });
                archive_entries.push(ArchiveEntry::FilePath {
                    rel_path,
                    disk_path: path,
                    size_bytes,
                });
                total_file_bytes = total_file_bytes.saturating_add(size_bytes);
                total_files += 1;
            }
            (ItemKind::File, AirDropOutgoingSource::Bytes(bytes)) => {
                let rel_path = sanitize_relative_path(&item.name)?;
                let size_bytes = bytes.len() as u64;
                let uti = resolve_file_uti(&item.mime_type, &rel_path);
                ask_files.push(AirDropAskFileEntry {
                    file_name: rel_path.clone(),
                    file_type: uti.to_string(),
                    file_bom_path: format!("./{rel_path}"),
                    file_is_directory: false,
                    convert_media_formats: false,
                    file_size: Some(size_bytes),
                });
                archive_entries.push(ArchiveEntry::FileBytes { rel_path, bytes });
                total_file_bytes = total_file_bytes.saturating_add(size_bytes);
                total_files += 1;
            }
            (ItemKind::Directory, AirDropOutgoingSource::DirectoryPath(dir_path)) => {
                let root_rel = sanitize_relative_path(&item.name)?;
                expand_directory_recursive(
                    &dir_path,
                    &root_rel,
                    &mut ask_files,
                    &mut archive_entries,
                    &mut total_file_bytes,
                    &mut total_files,
                )
                .await?;
            }
            (kind, _) => {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "mismatched AirDrop outgoing source for item '{}' ({kind})",
                        item.item_id
                    ),
                ));
            }
        }

        if ask_files.len().saturating_add(ask_items.len()) > AIRDROP_MAX_ARCHIVE_ITEMS {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!("AirDrop outgoing manifest exceeds limit {AIRDROP_MAX_ARCHIVE_ITEMS}"),
            ));
        }
    }

    Ok(PreparedTransfer {
        ask_files,
        ask_items,
        archive_entries,
        total_file_bytes,
        total_files,
    })
}

async fn expand_directory_recursive(
    root_disk_path: &Path,
    root_rel_path: &str,
    ask_files: &mut Vec<AirDropAskFileEntry>,
    archive_entries: &mut Vec<ArchiveEntry>,
    total_file_bytes: &mut u64,
    total_files: &mut usize,
) -> CoreResult<()> {
    let root_meta = tokio::fs::symlink_metadata(root_disk_path)
        .await
        .map_err(|e| {
            let code = if e.kind() == ErrorKind::NotFound {
                ErrorCode::StorageItemNotFound
            } else {
                ErrorCode::StorageIoError
            };
            CoreError::new(
                code,
                format!(
                    "failed reading directory metadata '{}': {e}",
                    root_disk_path.display()
                ),
            )
        })?;
    if root_meta.file_type().is_symlink() {
        return Err(CoreError::new(
            ErrorCode::PathSymlinkRejected,
            format!(
                "refusing to send symbolic link directory '{}'",
                root_disk_path.display()
            ),
        ));
    }
    if !root_meta.is_dir() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "expected directory at '{}', found non-directory",
                root_disk_path.display()
            ),
        ));
    }

    ask_files.push(AirDropAskFileEntry {
        file_name: root_rel_path.to_string(),
        file_type: "public.folder".to_string(),
        file_bom_path: format!("./{root_rel_path}"),
        file_is_directory: true,
        convert_media_formats: false,
        file_size: None,
    });
    archive_entries.push(ArchiveEntry::Dir {
        rel_path: root_rel_path.to_string(),
    });

    // Deterministic breadth/depth traversal using an explicit stack (no async recursion).
    let mut stack: Vec<(PathBuf, String)> =
        vec![(root_disk_path.to_path_buf(), root_rel_path.to_string())];

    while let Some((cur_disk, cur_rel)) = stack.pop() {
        let mut rd = tokio::fs::read_dir(&cur_disk).await.map_err(|e| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed reading directory '{}': {e}", cur_disk.display()),
            )
        })?;

        let mut children: Vec<(String, PathBuf)> = Vec::new();
        while let Some(entry) = rd.next_entry().await.map_err(|e| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed iterating directory entry in '{}': {e}",
                    cur_disk.display()
                ),
            )
        })? {
            let name = entry.file_name().into_string().map_err(|_| {
                CoreError::new(
                    ErrorCode::PathInvalidName,
                    format!(
                        "directory '{}' contains non-UTF8 filename",
                        cur_disk.display()
                    ),
                )
            })?;
            children.push((name, entry.path()));
        }

        // Sort lexicographically for deterministic archive layout.
        children.sort_by(|a, b| a.0.cmp(&b.0));

        let mut subdirs_to_push = Vec::new();
        for (name, child_path) in children {
            let child_rel = sanitize_relative_path(&format!("{cur_rel}/{name}"))?;
            let meta = tokio::fs::symlink_metadata(&child_path)
                .await
                .map_err(|e| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed reading metadata for '{}': {e}",
                            child_path.display()
                        ),
                    )
                })?;

            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "refusing to archive symbolic link '{}'",
                        child_path.display()
                    ),
                ));
            }

            if ask_files.len() >= AIRDROP_MAX_ARCHIVE_ITEMS {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!(
                        "AirDrop directory expansion exceeds limit {AIRDROP_MAX_ARCHIVE_ITEMS}"
                    ),
                ));
            }

            if meta.is_dir() {
                ask_files.push(AirDropAskFileEntry {
                    file_name: child_rel.clone(),
                    file_type: "public.folder".to_string(),
                    file_bom_path: format!("./{child_rel}"),
                    file_is_directory: true,
                    convert_media_formats: false,
                    file_size: None,
                });
                archive_entries.push(ArchiveEntry::Dir {
                    rel_path: child_rel.clone(),
                });
                subdirs_to_push.push((child_path, child_rel));
            } else if meta.is_file() {
                let size_bytes = meta.len();
                let uti = resolve_file_uti("", &child_rel);
                ask_files.push(AirDropAskFileEntry {
                    file_name: child_rel.clone(),
                    file_type: uti.to_string(),
                    file_bom_path: format!("./{child_rel}"),
                    file_is_directory: false,
                    convert_media_formats: false,
                    file_size: Some(size_bytes),
                });
                archive_entries.push(ArchiveEntry::FilePath {
                    rel_path: child_rel,
                    disk_path: child_path,
                    size_bytes,
                });
                *total_file_bytes = total_file_bytes.saturating_add(size_bytes);
                *total_files += 1;
            }
        }

        // Push subdirectories in reverse so lexicographically earliest is popped first.
        for sub in subdirs_to_push.into_iter().rev() {
            stack.push(sub);
        }
    }

    Ok(())
}

async fn stream_cpio_gzip_upload<W: AsyncWrite + Unpin>(
    writer: &mut W,
    entries: &[ArchiveEntry],
    total_bytes: u64,
    total_files: usize,
    cancel_rx: &mut watch::Receiver<bool>,
    idle_timeout: Duration,
    on_progress: &mut (dyn FnMut(AirDropProgress) + Send),
) -> CoreResult<()> {
    let mut cpio = CpioArchiveWriter::new(Vec::<u8>::with_capacity(UPLOAD_CHUNK_BYTES));
    let mut bytes_transferred: u64 = 0;
    let mut files_completed: usize = 0;

    for entry in entries {
        if *cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "AirDrop upload cancelled by local user",
            ));
        }

        match entry {
            ArchiveEntry::Dir { rel_path } => {
                cpio.write_directory(rel_path)?;
                flush_compressed_http_chunks(writer, cpio.get_mut(), cancel_rx, idle_timeout)
                    .await?;
            }
            ArchiveEntry::FileBytes { rel_path, bytes } => {
                let size_bytes = bytes.len() as u64;
                cpio.begin_file(rel_path, size_bytes)?;
                for chunk in bytes.chunks(UPLOAD_CHUNK_BYTES) {
                    if *cancel_rx.borrow() {
                        return Err(CoreError::new(
                            ErrorCode::TransferCancelledLocal,
                            "AirDrop upload cancelled by local user",
                        ));
                    }
                    cpio.write_file_chunk(chunk)?;
                    flush_compressed_http_chunks(writer, cpio.get_mut(), cancel_rx, idle_timeout)
                        .await?;
                    bytes_transferred = bytes_transferred.saturating_add(chunk.len() as u64);
                    on_progress(AirDropProgress {
                        current_path: rel_path.clone(),
                        bytes_transferred,
                        total_bytes,
                        files_completed,
                        total_files,
                    });
                }
                cpio.end_file(size_bytes)?;
                files_completed += 1;
                if size_bytes == 0 {
                    on_progress(AirDropProgress {
                        current_path: rel_path.clone(),
                        bytes_transferred,
                        total_bytes,
                        files_completed,
                        total_files,
                    });
                }
                flush_compressed_http_chunks(writer, cpio.get_mut(), cancel_rx, idle_timeout)
                    .await?;
            }
            ArchiveEntry::FilePath {
                rel_path,
                disk_path,
                size_bytes,
            } => {
                let mut file = File::open(disk_path).await.map_err(|e| {
                    let code = if e.kind() == ErrorKind::NotFound {
                        ErrorCode::StorageItemNotFound
                    } else {
                        ErrorCode::StorageIoError
                    };
                    CoreError::new(
                        code,
                        format!("failed opening '{}': {e}", disk_path.display()),
                    )
                })?;

                cpio.begin_file(rel_path, *size_bytes)?;
                let mut remaining = *size_bytes;
                let mut buf = vec![0u8; UPLOAD_CHUNK_BYTES];
                while remaining > 0 {
                    if *cancel_rx.borrow() {
                        return Err(CoreError::new(
                            ErrorCode::TransferCancelledLocal,
                            "AirDrop upload cancelled by local user",
                        ));
                    }
                    let want = (remaining as usize).min(buf.len());
                    let n = file.read(&mut buf[..want]).await.map_err(|e| {
                        CoreError::new(
                            ErrorCode::StorageIoError,
                            format!("failed reading '{}': {e}", disk_path.display()),
                        )
                    })?;
                    if n == 0 {
                        return Err(CoreError::new(
                            ErrorCode::IntegritySizeMismatch,
                            format!(
                                "source file '{}' shrank during AirDrop upload ({remaining} bytes short)",
                                disk_path.display()
                            ),
                        ));
                    }
                    cpio.write_file_chunk(&buf[..n])?;
                    flush_compressed_http_chunks(writer, cpio.get_mut(), cancel_rx, idle_timeout)
                        .await?;
                    remaining -= n as u64;
                    bytes_transferred = bytes_transferred.saturating_add(n as u64);
                    on_progress(AirDropProgress {
                        current_path: rel_path.clone(),
                        bytes_transferred,
                        total_bytes,
                        files_completed,
                        total_files,
                    });
                }
                cpio.end_file(*size_bytes)?;
                files_completed += 1;
                if *size_bytes == 0 {
                    on_progress(AirDropProgress {
                        current_path: rel_path.clone(),
                        bytes_transferred,
                        total_bytes,
                        files_completed,
                        total_files,
                    });
                }
                flush_compressed_http_chunks(writer, cpio.get_mut(), cancel_rx, idle_timeout)
                    .await?;
            }
        }
    }

    let final_bytes = cpio.finish()?;
    if !final_bytes.is_empty() {
        write_http_chunk_cancellable(writer, &final_bytes, cancel_rx, idle_timeout).await?;
    }
    // Emit HTTP/1.1 chunked terminator.
    write_raw_cancellable(writer, b"0\r\n\r\n", cancel_rx, idle_timeout).await?;
    tokio::time::timeout(idle_timeout, writer.flush())
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutTransferIdle,
                "timed out flushing AirDrop /Upload stream",
            )
        })?
        .map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed flushing AirDrop /Upload stream: {e}"),
            )
        })?;
    Ok(())
}

async fn flush_compressed_http_chunks<W: AsyncWrite + Unpin>(
    writer: &mut W,
    pending_buf: &mut Vec<u8>,
    cancel_rx: &mut watch::Receiver<bool>,
    idle_timeout: Duration,
) -> CoreResult<()> {
    if pending_buf.is_empty() {
        return Ok(());
    }
    let chunk = std::mem::take(pending_buf);
    write_http_chunk_cancellable(writer, &chunk, cancel_rx, idle_timeout).await
}

async fn write_http_chunk_cancellable<W: AsyncWrite + Unpin>(
    writer: &mut W,
    data: &[u8],
    cancel_rx: &mut watch::Receiver<bool>,
    idle_timeout: Duration,
) -> CoreResult<()> {
    if data.is_empty() {
        return Ok(());
    }
    let prefix = format!("{:x}\r\n", data.len());
    write_raw_cancellable(writer, prefix.as_bytes(), cancel_rx, idle_timeout).await?;
    write_raw_cancellable(writer, data, cancel_rx, idle_timeout).await?;
    write_raw_cancellable(writer, b"\r\n", cancel_rx, idle_timeout).await
}

async fn write_raw_cancellable<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    cancel_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
) -> CoreResult<()> {
    if *cancel_rx.borrow() {
        return Err(CoreError::new(
            ErrorCode::TransferCancelledLocal,
            "AirDrop upload cancelled by local user",
        ));
    }
    tokio::select! {
        biased;
        changed = cancel_rx.changed() => {
            if changed.is_ok() && *cancel_rx.borrow() {
                Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "AirDrop upload cancelled by local user",
                ))
            } else {
                tokio::time::timeout(timeout, writer.write_all(bytes))
                    .await
                    .map_err(|_| CoreError::new(
                        ErrorCode::TimeoutTransferIdle,
                        "AirDrop upload write timed out",
                    ))?
                    .map_err(|e| CoreError::new(
                        ErrorCode::ConnectionReset,
                        format!("AirDrop upload write failed: {e}"),
                    ))
            }
        }
        res = tokio::time::timeout(timeout, writer.write_all(bytes)) => {
            res.map_err(|_| CoreError::new(
                ErrorCode::TimeoutTransferIdle,
                "AirDrop upload write timed out",
            ))?
            .map_err(|e| CoreError::new(
                ErrorCode::ConnectionReset,
                format!("AirDrop upload write failed: {e}"),
            ))
        }
    }
}

async fn read_response_cancellable<R: AsyncRead + Unpin>(
    reader: &mut ConnReader<R>,
    cancel_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
    max_body_bytes: usize,
) -> CoreResult<AirDropHttpResponse> {
    if *cancel_rx.borrow() {
        return Err(CoreError::new(
            ErrorCode::TransferCancelledLocal,
            "AirDrop request cancelled by local user",
        ));
    }
    tokio::select! {
        biased;
        changed = cancel_rx.changed() => {
            if changed.is_ok() && *cancel_rx.borrow() {
                Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "AirDrop request cancelled by local user",
                ))
            } else {
                tokio::time::timeout(timeout, reader.read_response(max_body_bytes))
                    .await
                    .map_err(|_| CoreError::new(
                        ErrorCode::TimeoutTransferIdle,
                        "AirDrop response timed out",
                    ))?
            }
        }
        res = tokio::time::timeout(timeout, reader.read_response(max_body_bytes)) => {
            res.map_err(|_| CoreError::new(
                ErrorCode::TimeoutTransferIdle,
                "AirDrop response timed out",
            ))?
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn write_fixed_request<W: AsyncWrite + Unpin>(
    writer: &mut W,
    method: &str,
    target: &str,
    host: &str,
    content_type: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &[u8],
    keep_alive: bool,
) -> CoreResult<()> {
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: {conn}\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");

    writer.write_all(head.as_bytes()).await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed writing AirDrop request head: {e}"),
        )
    })?;
    if !body.is_empty() {
        writer.write_all(body).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed writing AirDrop request body: {e}"),
            )
        })?;
    }
    writer.flush().await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed flushing AirDrop request: {e}"),
        )
    })
}

async fn write_chunked_request_head<W: AsyncWrite + Unpin>(
    writer: &mut W,
    method: &str,
    target: &str,
    host: &str,
    content_type: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> CoreResult<()> {
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n"
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");

    writer.write_all(head.as_bytes()).await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed writing AirDrop chunked request head: {e}"),
        )
    })?;
    writer.flush().await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed flushing AirDrop chunked request head: {e}"),
        )
    })
}

fn resolve_file_uti(mime_type: &str, rel_path: &str) -> &'static str {
    if !mime_type.trim().is_empty() {
        let from_mime = mime_to_uti(mime_type);
        if from_mime != "public.data" {
            return from_mime;
        }
    }
    if let Some(ext) = Path::new(rel_path).extension().and_then(|e| e.to_str()) {
        return extension_to_uti(ext);
    }
    "public.data"
}

fn parse_device_kind_header(raw: &str) -> DeviceKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "mobile" => DeviceKind::Mobile,
        "web_guest" | "web" => DeviceKind::WebGuest,
        _ => DeviceKind::Desktop,
    }
}

fn map_airdrop_http_error(
    status: u16,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> CoreError {
    let header_code = headers
        .get(&HEADER_ERROR_CODE.to_ascii_lowercase())
        .and_then(|raw| parse_error_code_str(raw.trim()));

    let msg = std::str::from_utf8(body)
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("AirDrop peer returned HTTP {status}"));

    let code = match status {
        401 => header_code.unwrap_or(ErrorCode::TransferRejectedByUser),
        403 => header_code.unwrap_or(ErrorCode::TransferRejectedByPolicy),
        404 => header_code.unwrap_or(ErrorCode::TransferNotFound),
        409 => header_code.unwrap_or(ErrorCode::TransferCancelledRemote),
        429 => ErrorCode::RateLimited,
        507 => ErrorCode::StorageInsufficientSpace,
        400 => header_code.unwrap_or(ErrorCode::InvalidArgument),
        _ => header_code.unwrap_or(ErrorCode::AdapterProtocolIncompatible),
    };

    CoreError::new(code, msg)
}

fn parse_error_code_str(raw: &str) -> Option<ErrorCode> {
    ErrorCode::ALL.into_iter().find(|code| code.as_str() == raw)
}
