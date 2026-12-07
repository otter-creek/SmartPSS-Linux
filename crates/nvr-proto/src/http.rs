//! Lightweight HTTP/1.1 Digest-authenticating client over `tokio` + `httparse`.

use crate::digest::{build_authorization, parse_www_authenticate, random_cnonce, DigestChallenge};
use crate::error::NvrError;
use bytes::{Bytes, BytesMut};
use http::StatusCode;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const STREAM_CHUNK_SIZE: usize = 64 * 1024;

/// HTTP/1.1 client with automatic Dahua HTTP Digest authentication and streaming downloads.
pub struct DigestHttpClient {
    host: String,
    port: u16,
    username: String,
    password: String,
    timeout: Duration,
    auth_cache: Mutex<Option<(DigestChallenge, u32)>>,
}

struct ParsedHeaders {
    status: StatusCode,
    headers: Vec<(String, String)>,
    content_length: Option<u64>,
    chunked: bool,
}

enum BodySink<'a, F> {
    Memory(&'a mut Vec<u8>),
    File {
        file: &'a mut tokio::fs::File,
        total: Option<u64>,
        downloaded: u64,
        on_progress: &'a mut F,
    },
    Discard,
}

impl<'a, F: FnMut(u64, Option<u64>)> BodySink<'a, F> {
    async fn write_chunk(&mut self, data: &[u8]) -> Result<(), NvrError> {
        match self {
            BodySink::Memory(buf) => buf.extend_from_slice(data),
            BodySink::File {
                file,
                total,
                downloaded,
                on_progress,
            } => {
                file.write_all(data).await?;
                *downloaded += data.len() as u64;
                on_progress(*downloaded, *total);
            }
            BodySink::Discard => {}
        }
        Ok(())
    }
}

impl DigestHttpClient {
    pub fn new(
        host: impl Into<String>,
        port: u16,
        username: impl Into<String>,
        password: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            username: username.into(),
            password: password.into(),
            timeout,
            auth_cache: Mutex::new(None),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Perform an authenticated `GET` and return the body bytes.
    pub async fn get_bytes(&self, path_and_query: &str) -> Result<Bytes, NvrError> {
        let mut buf = Vec::new();
        let (parsed, mut reader) = self.send_authed_headers(path_and_query).await?;
        if let Some(len) = parsed.content_length {
            buf.reserve((len as usize).min(1024 * 1024));
        }
        let mut sink: BodySink<'_, fn(u64, Option<u64>)> = BodySink::Memory(&mut buf);
        read_body_to_sink(&mut reader, &parsed, &mut sink).await?;
        if !parsed.status.is_success() {
            let body = String::from_utf8_lossy(&buf).into_owned();
            return Err(NvrError::ApiStatus {
                status: parsed.status,
                body,
            });
        }
        Ok(Bytes::from(buf))
    }

    /// Perform an authenticated `GET` and decode the response body as UTF-8 (lossy).
    pub async fn get_text(&self, path_and_query: &str) -> Result<String, NvrError> {
        let bytes = self.get_bytes(path_and_query).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Stream an authenticated `GET` directly to `dest` without buffering the whole payload in RAM.
    pub async fn download_to_file<F>(
        &self,
        path_and_query: &str,
        dest: &Path,
        mut on_progress: F,
    ) -> Result<u64, NvrError>
    where
        F: FnMut(u64, Option<u64>),
    {
        let (parsed, mut reader) = self.send_authed_headers(path_and_query).await?;
        if !parsed.status.is_success() {
            let mut err_buf = Vec::new();
            let mut sink: BodySink<'_, fn(u64, Option<u64>)> = BodySink::Memory(&mut err_buf);
            let _ = read_body_to_sink(&mut reader, &parsed, &mut sink).await;
            let body = String::from_utf8_lossy(&err_buf).into_owned();
            return Err(NvrError::ApiStatus {
                status: parsed.status,
                body,
            });
        }

        let mut file = tokio::fs::File::create(dest).await?;
        let total = parsed.content_length;
        let written = {
            let mut sink = BodySink::File {
                file: &mut file,
                total,
                downloaded: 0,
                on_progress: &mut on_progress,
            };
            read_body_to_sink(&mut reader, &parsed, &mut sink).await?
        };
        file.flush().await?;
        Ok(written)
    }

    async fn send_authed_headers(
        &self,
        path_and_query: &str,
    ) -> Result<(ParsedHeaders, BufReader<TcpStream>), NvrError> {
        let auth_hdr = self.cached_auth_header(path_and_query).await;
        let (parsed, mut reader) = self
            .send_once(path_and_query, auth_hdr.as_deref())
            .await?;

        if parsed.status != StatusCode::UNAUTHORIZED {
            return Ok((parsed, reader));
        }

        let challenge_hdr = find_header(&parsed.headers, "www-authenticate").map(str::to_string);
        let mut discard: BodySink<'_, fn(u64, Option<u64>)> = BodySink::Discard;
        let _ = read_body_to_sink(&mut reader, &parsed, &mut discard).await;

        let Some(hdr) = challenge_hdr else {
            return Err(NvrError::Unauthorized);
        };
        let challenge = parse_www_authenticate(&hdr).ok_or(NvrError::Unauthorized)?;
        let retry_auth = self.store_and_build_auth(challenge, path_and_query).await;

        let (p2, mut r2) = self.send_once(path_and_query, Some(&retry_auth)).await?;
        if p2.status == StatusCode::UNAUTHORIZED {
            let mut discard2: BodySink<'_, fn(u64, Option<u64>)> = BodySink::Discard;
            let _ = read_body_to_sink(&mut r2, &p2, &mut discard2).await;
            return Err(NvrError::Unauthorized);
        }
        Ok((p2, r2))
    }

    async fn cached_auth_header(&self, path_and_query: &str) -> Option<String> {
        let mut guard = self.auth_cache.lock().await;
        let (challenge, nc) = guard.as_mut()?;
        *nc = nc.saturating_add(1);
        let cnonce = random_cnonce();
        Some(build_authorization(
            challenge,
            &self.username,
            &self.password,
            "GET",
            path_and_query,
            *nc,
            &cnonce,
        ))
    }

    async fn store_and_build_auth(&self, challenge: DigestChallenge, path_and_query: &str) -> String {
        let nc = 1;
        let cnonce = random_cnonce();
        let hdr = build_authorization(
            &challenge,
            &self.username,
            &self.password,
            "GET",
            path_and_query,
            nc,
            &cnonce,
        );
        let mut guard = self.auth_cache.lock().await;
        *guard = Some((challenge, nc));
        hdr
    }

    async fn send_once(
        &self,
        path_and_query: &str,
        authorization: Option<&str>,
    ) -> Result<(ParsedHeaders, BufReader<TcpStream>), NvrError> {
        send_http1_get(
            &self.host,
            self.port,
            path_and_query,
            authorization,
            self.timeout,
        )
        .await
    }
}

/// Issue a single unauthenticated HTTP/1.1 `GET` request (used by LAN discovery for `/cap.js`).
pub(crate) async fn send_unauthenticated_get(
    host: &str,
    port: u16,
    path_and_query: &str,
    timeout: Duration,
) -> Result<(StatusCode, Bytes), NvrError> {
    let (parsed, mut reader) = send_http1_get(host, port, path_and_query, None, timeout).await?;
    let mut buf = Vec::new();
    let mut sink: BodySink<'_, fn(u64, Option<u64>)> = BodySink::Memory(&mut buf);
    tokio::time::timeout(timeout, read_body_to_sink(&mut reader, &parsed, &mut sink))
        .await
        .map_err(|_| NvrError::Timeout(format!("reading body from {host}:{port}{path_and_query}")))??;
    Ok((parsed.status, Bytes::from(buf)))
}

async fn send_http1_get(
    host: &str,
    port: u16,
    path_and_query: &str,
    authorization: Option<&str>,
    timeout: Duration,
) -> Result<(ParsedHeaders, BufReader<TcpStream>), NvrError> {
    let addr = format!("{host}:{port}");
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| NvrError::Timeout(format!("connecting to {addr}")))??;

    let mut req = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: SmartPSS-Linux/0.1\r\nAccept: */*\r\nConnection: close\r\n"
    );
    if let Some(auth) = authorization {
        req.push_str(&format!("Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");

    tokio::time::timeout(timeout, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| NvrError::Timeout(format!("writing HTTP request to {addr}")))??;

    let mut reader = BufReader::new(stream);
    let parsed = tokio::time::timeout(timeout, read_response_headers(&mut reader))
        .await
        .map_err(|_| NvrError::Timeout(format!("reading HTTP headers from {addr}")))??;
    Ok((parsed, reader))
}

async fn read_response_headers<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<ParsedHeaders, NvrError> {
    let mut header_buf = BytesMut::with_capacity(2048);
    loop {
        let prev_len = header_buf.len();
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Err(NvrError::Http("unexpected EOF while reading HTTP headers".into()));
        }
        let chunk_len = chunk.len();
        header_buf.extend_from_slice(chunk);

        if header_buf.len() > MAX_HEADER_BYTES {
            reader.consume(chunk_len);
            return Err(NvrError::Http("HTTP response headers exceeded 64 KiB".into()));
        }

        let mut headers_storage = [httparse::EMPTY_HEADER; 64];
        let mut resp = httparse::Response::new(&mut headers_storage);
        match resp
            .parse(&header_buf)
            .map_err(|e| NvrError::Http(format!("malformed HTTP response: {e}")))?
        {
            httparse::Status::Complete(header_len) => {
                // Consume only the bytes belonging to the header from `reader`'s internal buffer
                // so any body bytes that arrived in the same read remain unread in `reader`.
                reader.consume(header_len - prev_len);

                let code = resp
                    .code
                    .ok_or_else(|| NvrError::Http("missing HTTP status code".into()))?;
                let status = StatusCode::from_u16(code)
                    .map_err(|e| NvrError::Http(format!("invalid status code {code}: {e}")))?;

                let mut headers = Vec::with_capacity(resp.headers.len());
                for h in resp.headers.iter() {
                    headers.push((
                        h.name.to_string(),
                        String::from_utf8_lossy(h.value).trim().to_string(),
                    ));
                }

                let chunked = find_header(&headers, "transfer-encoding")
                    .map(|v| v.to_ascii_lowercase().contains("chunked"))
                    .unwrap_or(false);
                let content_length = if chunked {
                    None
                } else {
                    find_header(&headers, "content-length").and_then(|v| v.parse::<u64>().ok())
                };

                return Ok(ParsedHeaders {
                    status,
                    headers,
                    content_length,
                    chunked,
                });
            }
            httparse::Status::Partial => {
                reader.consume(chunk_len);
            }
        }
    }
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

async fn read_body_to_sink<R: AsyncRead + Unpin, F: FnMut(u64, Option<u64>)>(
    reader: &mut BufReader<R>,
    parsed: &ParsedHeaders,
    sink: &mut BodySink<'_, F>,
) -> Result<u64, NvrError> {
    if parsed.status == StatusCode::NO_CONTENT || parsed.status == StatusCode::NOT_MODIFIED {
        return Ok(0);
    }

    let mut total_written = 0u64;
    if parsed.chunked {
        loop {
            let mut size_line = String::new();
            let n = reader.read_line(&mut size_line).await?;
            if n == 0 {
                return Err(NvrError::Http("unexpected EOF in chunked body".into()));
            }
            let size_hex = size_line
                .trim_end_matches(&['\r', '\n'][..])
                .split(';')
                .next()
                .unwrap_or("")
                .trim();
            let chunk_size = usize::from_str_radix(size_hex, 16)
                .map_err(|e| NvrError::Http(format!("invalid chunk size '{size_hex}': {e}")))?;
            if chunk_size == 0 {
                let mut trailer = String::new();
                loop {
                    trailer.clear();
                    let t = reader.read_line(&mut trailer).await?;
                    if t == 0 || trailer == "\r\n" || trailer == "\n" {
                        break;
                    }
                }
                break;
            }
            let mut remaining = chunk_size;
            let mut buf = vec![0u8; remaining.min(STREAM_CHUNK_SIZE)];
            while remaining > 0 {
                let to_read = remaining.min(buf.len());
                reader.read_exact(&mut buf[..to_read]).await?;
                sink.write_chunk(&buf[..to_read]).await?;
                remaining -= to_read;
                total_written += to_read as u64;
            }
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf).await?;
        }
    } else if let Some(len) = parsed.content_length {
        let mut remaining = len;
        let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            reader.read_exact(&mut buf[..to_read]).await?;
            sink.write_chunk(&buf[..to_read]).await?;
            remaining -= to_read as u64;
            total_written += to_read as u64;
        }
    } else {
        let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            sink.write_chunk(&buf[..n]).await?;
            total_written += n as u64;
        }
    }
    Ok(total_written)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_from_raw(raw: &[u8]) -> (ParsedHeaders, Vec<u8>) {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let data = raw.to_vec();
        tokio::spawn(async move {
            let _ = server.write_all(&data).await;
            let _ = server.shutdown().await;
        });

        let mut reader = BufReader::new(&mut client);
        let parsed = read_response_headers(&mut reader).await.unwrap();
        let mut out = Vec::new();
        let mut sink: BodySink<'_, fn(u64, Option<u64>)> = BodySink::Memory(&mut out);
        read_body_to_sink(&mut reader, &parsed, &mut sink)
            .await
            .unwrap();
        (parsed, out)
    }

    #[tokio::test]
    async fn parses_content_length_with_inline_body() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world";
        let (parsed, body) = read_from_raw(raw).await;
        assert_eq!(parsed.status, StatusCode::OK);
        assert_eq!(parsed.content_length, Some(11));
        assert_eq!(body, b"hello world");
    }

    #[tokio::test]
    async fn parses_chunked_encoding_with_extensions_and_trailers() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nX-Done: yes\r\n\r\n";
        let (parsed, body) = read_from_raw(raw).await;
        assert_eq!(parsed.status, StatusCode::OK);
        assert!(parsed.chunked);
        assert_eq!(body, b"hello world");
    }

    #[tokio::test]
    async fn parses_eof_delimited_body() {
        let raw = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nstreamed-to-eof";
        let (parsed, body) = read_from_raw(raw).await;
        assert_eq!(parsed.content_length, None);
        assert!(!parsed.chunked);
        assert_eq!(body, b"streamed-to-eof");
    }
}
