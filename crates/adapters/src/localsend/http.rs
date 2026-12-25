//! Lightweight pure-Tokio HTTP/1.1 framing and streaming body reader shared by
//! both plain TCP and TLS LocalSend v2 server/client connections.

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use dazzdrop_core::{CoreError, CoreResult, ErrorCode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

/// Maximum size of an HTTP/1.1 start line + headers block (`64 KiB`).
pub(crate) const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;

/// Maximum number of HTTP headers accepted on a single message.
const MAX_HTTP_HEADERS: usize = 128;

/// Parsed HTTP/1.1 request head (method, path, raw query, lowercase headers).
#[derive(Debug)]
pub(crate) struct HttpRequestHead {
    pub method: String,
    pub path: String,
    pub query: String,
    #[allow(dead_code)]
    pub headers: HashMap<String, String>,
    pub content_length: Option<u64>,
    pub chunked: bool,
}

/// Parsed HTTP/1.1 response head + body bytes.
#[derive(Debug)]
pub(crate) struct HttpResponse {
    pub status: u16,
    #[allow(dead_code)]
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// Streaming HTTP/1.1 request body reader implementing [`tokio::io::AsyncRead`].
///
/// Supports both `Content-Length` fixed-length bodies and `Transfer-Encoding: chunked`
/// streams without buffering large payloads in RAM.
pub struct LocalSendBodyStream {
    inner: Box<dyn AsyncRead + Send + Unpin>,
    buf: Vec<u8>,
    pos: usize,
    mode: BodyMode,
    declared_len: Option<u64>,
}

enum BodyMode {
    Fixed { remaining: u64 },
    Chunked(ChunkedState),
    Eof,
}

enum ChunkedState {
    ReadingSizeLine,
    ReadingData { remaining: u64 },
    ReadingDataCrlf { skipped: u8 },
    ReadingTrailers,
    Done,
}

impl std::fmt::Debug for LocalSendBodyStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSendBodyStream")
            .field("declared_len", &self.declared_len)
            .field("buffered_bytes", &(self.buf.len().saturating_sub(self.pos)))
            .finish()
    }
}

impl LocalSendBodyStream {
    /// Creates a fixed-length streaming body reader.
    pub(crate) fn fixed(
        inner: Box<dyn AsyncRead + Send + Unpin>,
        prefix: Vec<u8>,
        content_length: u64,
    ) -> Self {
        Self {
            inner,
            buf: prefix,
            pos: 0,
            mode: if content_length == 0 {
                BodyMode::Eof
            } else {
                BodyMode::Fixed {
                    remaining: content_length,
                }
            },
            declared_len: Some(content_length),
        }
    }

    /// Creates a `Transfer-Encoding: chunked` streaming body reader.
    pub(crate) fn chunked(inner: Box<dyn AsyncRead + Send + Unpin>, prefix: Vec<u8>) -> Self {
        Self {
            inner,
            buf: prefix,
            pos: 0,
            mode: BodyMode::Chunked(ChunkedState::ReadingSizeLine),
            declared_len: None,
        }
    }

    /// Returns the declared `Content-Length` when known (`None` for chunked transfer encoding).
    pub fn content_length(&self) -> Option<u64> {
        self.declared_len
    }

    /// Convenience helper to collect a bounded body into memory (e.g. for tests or small payloads).
    pub async fn read_to_vec(mut self, max_bytes: usize) -> CoreResult<Vec<u8>> {
        let mut out = Vec::new();
        let mut scratch = [0u8; 8192];
        loop {
            let n = self.read(&mut scratch).await.map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed reading LocalSend upload body: {e}"),
                )
            })?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_bytes {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!("body exceeds maximum allowed size of {max_bytes} bytes"),
                ));
            }
            out.extend_from_slice(&scratch[..n]);
        }
        Ok(out)
    }

    fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
    }

    fn poll_fill_buf(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        if self.pos > 0 && self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos > 4096 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }

        let mut tmp = [0u8; 8192];
        let mut read_buf = ReadBuf::new(&mut tmp);
        match Pin::new(&mut *self.inner).poll_read(cx, &mut read_buf) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {
                let n = read_buf.filled().len();
                if n > 0 {
                    self.buf.extend_from_slice(read_buf.filled());
                }
                Poll::Ready(Ok(n))
            }
        }
    }
}

impl AsyncRead for LocalSendBodyStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        loop {
            match &mut this.mode {
                BodyMode::Eof => return Poll::Ready(Ok(())),
                BodyMode::Fixed { remaining } => {
                    if *remaining == 0 {
                        this.mode = BodyMode::Eof;
                        return Poll::Ready(Ok(()));
                    }
                    let available = this.buf.len().saturating_sub(this.pos);
                    if available > 0 {
                        let to_copy = (available as u64)
                            .min(*remaining)
                            .min(out.remaining() as u64)
                            as usize;
                        out.put_slice(&this.buf[this.pos..this.pos + to_copy]);
                        this.consume(to_copy);
                        if let BodyMode::Fixed { remaining } = &mut this.mode {
                            *remaining -= to_copy as u64;
                            if *remaining == 0 {
                                this.mode = BodyMode::Eof;
                            }
                        }
                        return Poll::Ready(Ok(()));
                    }

                    // Read directly into `out` capped at `remaining`.
                    let cap = (*remaining).min(out.remaining() as u64) as usize;
                    let mut limited = out.take(cap);
                    let before = limited.filled().len();
                    match Pin::new(&mut *this.inner).poll_read(cx, &mut limited) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(())) => {
                            let n = limited.filled().len() - before;
                            if n == 0 {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "truncated fixed-length HTTP body",
                                )));
                            }
                            out.advance(n);
                            if let BodyMode::Fixed { remaining } = &mut this.mode {
                                *remaining -= n as u64;
                                if *remaining == 0 {
                                    this.mode = BodyMode::Eof;
                                }
                            }
                            return Poll::Ready(Ok(()));
                        }
                    }
                }
                BodyMode::Chunked(state) => match state {
                    ChunkedState::Done => {
                        this.mode = BodyMode::Eof;
                        return Poll::Ready(Ok(()));
                    }
                    ChunkedState::ReadingSizeLine => {
                        if let Some(crlf_idx) = find_crlf(this.buffered()) {
                            let line = std::str::from_utf8(&this.buffered()[..crlf_idx])
                                .map_err(|_| {
                                    io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "non-UTF8 chunk size line",
                                    )
                                })?
                                .trim();
                            let size_hex = line.split(';').next().unwrap_or("").trim();
                            let chunk_len = u64::from_str_radix(size_hex, 16).map_err(|_| {
                                io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    format!("invalid HTTP chunk size '{size_hex}'"),
                                )
                            })?;
                            this.consume(crlf_idx + 2);
                            this.mode = if chunk_len == 0 {
                                BodyMode::Chunked(ChunkedState::ReadingTrailers)
                            } else {
                                BodyMode::Chunked(ChunkedState::ReadingData {
                                    remaining: chunk_len,
                                })
                            };
                            continue;
                        }
                        if this.buffered().len() > 1024 {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "HTTP chunk size line too long",
                            )));
                        }
                        match this.poll_fill_buf(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF reading chunk size",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                    ChunkedState::ReadingData { remaining } => {
                        let rem = *remaining;
                        if rem == 0 {
                            this.mode =
                                BodyMode::Chunked(ChunkedState::ReadingDataCrlf { skipped: 0 });
                            continue;
                        }
                        let available = this.buffered().len();
                        if available > 0 {
                            let to_copy =
                                (available as u64).min(rem).min(out.remaining() as u64) as usize;
                            out.put_slice(&this.buf[this.pos..this.pos + to_copy]);
                            this.consume(to_copy);
                            let next_rem = rem - to_copy as u64;
                            this.mode = if next_rem == 0 {
                                BodyMode::Chunked(ChunkedState::ReadingDataCrlf { skipped: 0 })
                            } else {
                                BodyMode::Chunked(ChunkedState::ReadingData {
                                    remaining: next_rem,
                                })
                            };
                            return Poll::Ready(Ok(()));
                        }
                        match this.poll_fill_buf(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF inside HTTP chunk",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                    ChunkedState::ReadingDataCrlf { skipped } => {
                        let skipped_val = *skipped;
                        let need = 2usize.saturating_sub(skipped_val as usize);
                        let available = this.buffered().len();
                        if available >= need {
                            let slice = &this.buffered()[..need];
                            let valid =
                                matches!((skipped_val, slice), (0, [b'\r', b'\n']) | (1, [b'\n']));
                            if !valid {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "missing CRLF after HTTP chunk data",
                                )));
                            }
                            this.consume(need);
                            this.mode = BodyMode::Chunked(ChunkedState::ReadingSizeLine);
                            continue;
                        } else if available == 1 && skipped_val == 0 {
                            if this.buffered()[0] != b'\r' {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "expected CR after HTTP chunk data",
                                )));
                            }
                            this.consume(1);
                            this.mode =
                                BodyMode::Chunked(ChunkedState::ReadingDataCrlf { skipped: 1 });
                        }
                        match this.poll_fill_buf(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF reading chunk terminator",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                    ChunkedState::ReadingTrailers => {
                        if let Some(crlf_idx) = find_crlf(this.buffered()) {
                            this.consume(crlf_idx + 2);
                            if crlf_idx == 0 {
                                this.mode = BodyMode::Chunked(ChunkedState::Done);
                            }
                            continue;
                        }
                        if this.buffered().len() > MAX_HTTP_HEADER_BYTES {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "HTTP chunk trailers too large",
                            )));
                        }
                        match this.poll_fill_buf(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF reading chunk trailers",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                },
            }
        }
    }
}

/// Reads an HTTP/1.1 request head from `reader`, returning the parsed head and
/// any body bytes already read into the header buffer.
pub(crate) async fn read_http_request_head<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> CoreResult<(HttpRequestHead, Vec<u8>)> {
    let (header_bytes, leftover) = read_until_header_end(reader).await?;
    let header_str = std::str::from_utf8(&header_bytes).map_err(|_| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "HTTP request headers are not valid UTF-8",
        )
    })?;

    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "missing HTTP request line",
        )
    })?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| CoreError::new(ErrorCode::ProtocolMalformedFrame, "missing HTTP method"))?
        .to_string();
    let target = parts.next().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "missing HTTP request target",
        )
    })?;
    let version = parts
        .next()
        .ok_or_else(|| CoreError::new(ErrorCode::ProtocolMalformedFrame, "missing HTTP version"))?;
    if !version.starts_with("HTTP/1.") {
        return Err(CoreError::new(
            ErrorCode::ProtocolVersionUnsupported,
            format!("unsupported HTTP version '{version}'"),
        ));
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.to_string(), String::new()),
    };

    let headers = parse_headers(lines)?;
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let content_length = match headers.get("content-length") {
        Some(v) => Some(v.trim().parse::<u64>().map_err(|_| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("invalid Content-Length header '{v}'"),
            )
        })?),
        None => None,
    };

    Ok((
        HttpRequestHead {
            method,
            path,
            query,
            headers,
            content_length,
            chunked,
        },
        leftover,
    ))
}

/// Writes an HTTP/1.1 response with `Connection: close`.
pub(crate) async fn write_http_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    status: u16,
    content_type: Option<&str>,
    body: &[u8],
) -> CoreResult<()> {
    let reason = status_reason(status);
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    head.push_str("\r\n");

    writer.write_all(head.as_bytes()).await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("write response head: {e}"),
        )
    })?;
    if !body.is_empty() {
        writer.write_all(body).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("write response body: {e}"),
            )
        })?;
    }
    writer
        .flush()
        .await
        .map_err(|e| CoreError::new(ErrorCode::ConnectionReset, format!("flush response: {e}")))?;
    Ok(())
}

/// Writes an HTTP/1.1 request head (`Connection: close`) without body bytes.
pub(crate) async fn write_http_request_head<W: AsyncWrite + Unpin>(
    writer: &mut W,
    method: &str,
    target: &str,
    host: &str,
    content_type: Option<&str>,
    content_length: u64,
) -> CoreResult<()> {
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {content_length}\r\n"
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes()).await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed writing HTTP request head: {e}"),
        )
    })
}

/// Reads a complete HTTP/1.1 response up to `max_body_bytes`.
pub(crate) async fn read_http_response<R: AsyncRead + Unpin + Send + 'static>(
    mut reader: R,
    max_body_bytes: usize,
) -> CoreResult<HttpResponse> {
    let (header_bytes, leftover) = read_until_header_end(&mut reader).await?;
    let header_str = std::str::from_utf8(&header_bytes).map_err(|_| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "HTTP response headers are not valid UTF-8",
        )
    })?;

    let mut lines = header_str.split("\r\n");
    let status_line = lines.next().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "missing HTTP response status line",
        )
    })?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("unexpected HTTP response version '{version}'"),
        ));
    }
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("invalid HTTP status line '{status_line}'"),
            )
        })?;

    let headers = parse_headers(lines)?;
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let content_length = match headers.get("content-length") {
        Some(v) => Some(v.trim().parse::<u64>().map_err(|_| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("invalid response Content-Length '{v}'"),
            )
        })?),
        None => None,
    };

    let body = if status == 204 || status == 304 {
        Vec::new()
    } else if chunked {
        let stream = LocalSendBodyStream::chunked(Box::new(reader), leftover);
        stream.read_to_vec(max_body_bytes).await?
    } else if let Some(len) = content_length {
        if len > max_body_bytes as u64 {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!("HTTP response body {len} exceeds limit {max_body_bytes}"),
            ));
        }
        let stream = LocalSendBodyStream::fixed(Box::new(reader), leftover, len);
        stream.read_to_vec(max_body_bytes).await?
    } else {
        // Connection: close without explicit Content-Length -> read until EOF.
        let mut out = leftover;
        if out.len() > max_body_bytes {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!("HTTP response body exceeds limit {max_body_bytes}"),
            ));
        }
        let mut scratch = [0u8; 4096];
        loop {
            let n = reader.read(&mut scratch).await.map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed reading HTTP response body: {e}"),
                )
            })?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_body_bytes {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!("HTTP response body exceeds limit {max_body_bytes}"),
                ));
            }
            out.extend_from_slice(&scratch[..n]);
        }
        out
    };

    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

async fn read_until_header_end<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> CoreResult<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = find_header_end(&buf) {
            let leftover = buf.split_off(pos + 4);
            buf.truncate(pos);
            return Ok((buf, leftover));
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "HTTP headers exceed maximum allowed length",
            ));
        }
        let n = reader.read(&mut chunk).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed reading HTTP headers: {e}"),
            )
        })?;
        if n == 0 {
            return Err(CoreError::new(
                ErrorCode::ConnectionReset,
                "peer closed connection before sending complete HTTP headers",
            ));
        }
        let allowed = MAX_HTTP_HEADER_BYTES.saturating_sub(buf.len()).min(n);
        buf.extend_from_slice(&chunk[..allowed]);
    }
}

fn parse_headers<'a>(lines: impl Iterator<Item = &'a str>) -> CoreResult<HashMap<String, String>> {
    let mut headers = HashMap::new();
    let mut count = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        count += 1;
        if count > MAX_HTTP_HEADERS {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "too many HTTP headers",
            ));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("malformed HTTP header line '{line}'"),
            )
        })?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    Ok(headers)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        507 => "Insufficient Storage",
        _ => "Status",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chunked_body_stream_decodes_multi_chunk_and_trailers() {
        let raw = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\nX-Trailer: ok\r\n\r\n";
        let cursor = io::Cursor::new(raw[3..].to_vec());
        let stream = LocalSendBodyStream::chunked(Box::new(cursor), raw[..3].to_vec());
        let decoded = stream.read_to_vec(1024).await.unwrap();
        assert_eq!(decoded, b"hello world");
    }

    #[tokio::test]
    async fn fixed_body_stream_combines_prefix_and_reader_exact_length() {
        let prefix = b"abc".to_vec();
        let rest = io::Cursor::new(b"defghEXTRA".to_vec());
        let stream = LocalSendBodyStream::fixed(Box::new(rest), prefix, 8);
        assert_eq!(stream.content_length(), Some(8));
        let decoded = stream.read_to_vec(1024).await.unwrap();
        assert_eq!(decoded, b"abcdefgh");
    }
}
