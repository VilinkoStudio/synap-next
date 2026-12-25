//! 命令行访问正在跑的节点。这里不打开卷。

use std::borrow::Cow;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// 单个响应允许的最大字节数，防止服务端异常或恶意输入让客户端无界分配。
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

pub fn get_json(base: &str, path: &str) -> Result<serde_json::Value, ClientError> {
    send_json(base, "GET", path, None)
}

pub fn send_json(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<serde_json::Value, ClientError> {
    send_with_timeout(base, method, path, body, Duration::from_secs(10))
}

/// 插件可能改变全库的投影定义；等待重建完成，不因普通查询的响应时限中断或重发写入。
pub fn send_with_timeout(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    response_timeout: Duration,
) -> Result<serde_json::Value, ClientError> {
    let (host, port) = parse_base(base)?;
    let addr = (host.as_str(), port)
        .to_socket_addrs_first()
        .map_err(|err| ClientError::Unreachable {
            url: base.to_owned(),
            detail: err.to_string(),
        })?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|err| {
        ClientError::Unreachable {
            url: base.to_owned(),
            detail: err.to_string(),
        }
    })?;
    stream
        .set_read_timeout(Some(response_timeout))
        .map_err(|err| ClientError::Io(err.to_string()))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|err| ClientError::Io(err.to_string()))?;
    let payload = body
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|err| ClientError::BadResponse(err.to_string()))?
        .unwrap_or_default();
    let headers = if body.is_some() {
        format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        )
    } else {
        String::new()
    };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\n{headers}Connection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .and_then(|_| stream.write_all(&payload))
        .map_err(|err| ClientError::Io(err.to_string()))?;

    // 多读一个字节用于判断是否超过上限；整个链路仍以字节为单位。
    let mut bytes = Vec::new();
    (&mut stream)
        .take(MAX_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| ClientError::Io(err.to_string()))?;
    let (code, body) = parse_response(&bytes)?;
    if !(200..300).contains(&code) {
        // 非成功响应即使 body 不是合法 UTF-8 也要保留状态与消息，便于诊断。
        return Err(ClientError::Status {
            code: code.to_string(),
            body: String::from_utf8_lossy(&body).into_owned(),
        });
    }
    let payload =
        std::str::from_utf8(&body).map_err(|_| ClientError::Response(ResponseError::NotUtf8))?;
    serde_json::from_str(payload).map_err(|err| ClientError::BadResponse(err.to_string()))
}

/// 在字节上解完 HTTP 响应：状态行、头部、chunked/定长 body，之后才允许做 UTF-8 解码。
/// 返回的 body 只有在 chunked 时才复制。
fn parse_response(bytes: &[u8]) -> Result<(u16, Cow<'_, [u8]>), ClientError> {
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(ResponseError::TooLarge.into());
    }
    let head_end = find_bytes(bytes, b"\r\n\r\n").ok_or(ResponseError::MissingHeaderBreak)?;
    let head = &bytes[..head_end];
    let raw_body = &bytes[head_end + 4..];

    let mut lines = header_lines(head);
    let status_line = lines.next().ok_or(ResponseError::MissingStatusLine)?;
    let code = parse_status_code(status_line)?;

    let mut chunked = false;
    let mut content_length = None;
    for line in lines {
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            continue;
        };
        let name = trim_ascii(&line[..colon]);
        let value = trim_ascii(&line[colon + 1..]);
        if name.eq_ignore_ascii_case(b"transfer-encoding") {
            chunked |= has_token(value, b"chunked");
        } else if name.eq_ignore_ascii_case(b"content-length") {
            content_length = Some(parse_decimal(value)?);
        }
    }

    let body = if chunked {
        Cow::Owned(decode_chunked(raw_body)?)
    } else if let Some(expected) = content_length {
        if raw_body.len() < expected {
            return Err(ResponseError::ShortBody {
                expected,
                actual: raw_body.len(),
            }
            .into());
        }
        // 只取声明长度，尾部多余字节不进入 JSON。
        Cow::Borrowed(&raw_body[..expected])
    } else {
        Cow::Borrowed(raw_body)
    };
    Ok((code, body))
}

/// 逐行遍历头部字节（含状态行），兼容 CRLF 与裸 LF 行尾。
fn header_lines(head: &[u8]) -> impl Iterator<Item = &[u8]> {
    head.split(|&byte| byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

fn parse_status_code(line: &[u8]) -> Result<u16, ResponseError> {
    let mut parts = line
        .split(|&byte| byte == b' ')
        .filter(|part| !part.is_empty());
    let version = parts.next().ok_or(ResponseError::MissingStatusLine)?;
    if !version.starts_with(b"HTTP/") {
        return Err(ResponseError::BadStatusLine);
    }
    let code = parts.next().ok_or(ResponseError::BadStatusLine)?;
    if code.len() != 3 || !code.iter().all(u8::is_ascii_digit) {
        return Err(ResponseError::BadStatusLine);
    }
    let mut value = 0u16;
    for &digit in code {
        value = value * 10 + u16::from(digit - b'0');
    }
    Ok(value)
}

fn parse_decimal(digits: &[u8]) -> Result<usize, ResponseError> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(ResponseError::BadContentLength);
    }
    let mut value: usize = 0;
    for &digit in digits {
        value = value
            .checked_mul(10)
            .and_then(|value| value.checked_add(usize::from(digit - b'0')))
            .ok_or(ResponseError::BadContentLength)?;
    }
    Ok(value)
}

/// 只接受十六进制长度行（可带 `;` 扩展），长度按字节处理并在溢出时报错。
fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, ResponseError> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = find_bytes(rest, b"\r\n") else {
            return Err(ResponseError::UnterminatedChunks);
        };
        let size_line = &rest[..line_end];
        let size_text = match size_line.iter().position(|&byte| byte == b';') {
            Some(end) => &size_line[..end],
            None => size_line,
        };
        let size_text = trim_ascii(size_text);
        if size_text.is_empty() || !size_text.iter().all(u8::is_ascii_hexdigit) {
            return Err(ResponseError::BadChunkSize);
        }
        let mut size: usize = 0;
        for &digit in size_text {
            let Some(nibble) = (digit as char).to_digit(16) else {
                return Err(ResponseError::BadChunkSize);
            };
            let nibble = nibble as usize;
            size = size
                .checked_mul(16)
                .and_then(|size| size.checked_add(nibble))
                .ok_or(ResponseError::ChunkSizeOverflow)?;
        }
        rest = &rest[line_end + 2..];
        if size == 0 {
            // 终止块之后是可选 trailer；正常 JSON 不读取尾部多余字节。
            return Ok(out);
        }
        let Some(data_end) = size.checked_add(2) else {
            return Err(ResponseError::ChunkSizeOverflow);
        };
        if rest.len() < data_end {
            return Err(ResponseError::ShortChunkBody);
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..data_end] != b"\r\n" {
            return Err(ResponseError::MissingChunkCrlf);
        }
        rest = &rest[data_end..];
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let [rest @ .., last] = bytes {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn has_token(value: &[u8], token: &[u8]) -> bool {
    value
        .split(|&byte| byte == b',')
        .any(|part| trim_ascii(part).eq_ignore_ascii_case(token))
}

fn parse_base(base: &str) -> Result<(String, u16), ClientError> {
    let Some(rest) = base.strip_prefix("http://") else {
        return Err(ClientError::Url(base.to_owned()));
    };
    let rest = rest.trim_end_matches('/');
    let Some((host, port)) = rest.rsplit_once(':') else {
        return Err(ClientError::Url(base.to_owned()));
    };
    if host.is_empty() {
        return Err(ClientError::Url(base.to_owned()));
    }
    let port = port
        .parse::<u16>()
        .map_err(|_| ClientError::Url(base.to_owned()))?;
    Ok((host.to_owned(), port))
}

trait FirstAddr {
    fn to_socket_addrs_first(&self) -> std::io::Result<std::net::SocketAddr>;
}

impl FirstAddr for (&str, u16) {
    fn to_socket_addrs_first(&self) -> std::io::Result<std::net::SocketAddr> {
        use std::net::ToSocketAddrs;
        self.to_socket_addrs()?
            .next()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no address"))
    }
}

/// 响应解帧失败的具体类别，便于调用方按类型处理而不是匹配错误文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResponseError {
    #[error("response exceeds {} MiB", MAX_RESPONSE_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("missing header break")]
    MissingHeaderBreak,
    #[error("missing status line")]
    MissingStatusLine,
    #[error("malformed status line")]
    BadStatusLine,
    #[error("content-length is not a decimal number")]
    BadContentLength,
    #[error("body is shorter than content-length")]
    ShortBody { expected: usize, actual: usize },
    #[error("unterminated chunked body")]
    UnterminatedChunks,
    #[error("chunk size line is not hexadecimal")]
    BadChunkSize,
    #[error("chunk size overflows")]
    ChunkSizeOverflow,
    #[error("truncated chunk body")]
    ShortChunkBody,
    #[error("chunk data is not followed by CRLF")]
    MissingChunkCrlf,
    #[error("response body is not utf-8")]
    NotUtf8,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("url must look like http://127.0.0.1:8790, got {0}")]
    Url(String),
    #[error(
        "cannot reach {url} ({detail}). Start the node with `synap-node serve --data-dir <dir>`"
    )]
    Unreachable { url: String, detail: String },
    #[error("io: {0}")]
    Io(String),
    #[error("node returned {code}: {body}")]
    Status { code: String, body: String },
    #[error("bad response: {0}")]
    Response(#[from] ResponseError),
    #[error("bad response: {0}")]
    BadResponse(String),
}
