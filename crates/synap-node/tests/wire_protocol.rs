//! 真实字节流回归：客户端必须按字节解 HTTP 响应（P2-02/P2-04）。
//!
//! 每个用例用一次性 TcpListener 提供原始响应字节，客户端通过真实 socket 读取，
//! 断言外部可观察结果（解析值或错误类别），不依赖内部调用次数。

#[path = "../src/client.rs"]
mod client;

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::thread;

use client::{ClientError, ResponseError};

fn round_trip(response: &[u8]) -> Result<serde_json::Value, ClientError> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let bytes = response.to_vec();
    let handle = thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 512];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = conn.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
        }
        conn.write_all(&bytes).unwrap();
        conn.flush().unwrap();
        let _ = conn.shutdown(Shutdown::Write);
        let mut sink = [0u8; 64];
        let _ = conn.read(&mut sink);
    });
    let result = client::get_json(&format!("http://{addr}"), "/v1/test");
    handle.join().unwrap();
    result
}

fn chunked_body(chunks: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in chunks {
        out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn chunked_response(chunks: &[&[u8]]) -> Vec<u8> {
    let mut out =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n"
            .to_vec();
    out.extend_from_slice(&chunked_body(chunks));
    out
}

fn plain_response(body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn assert_classified(response: &[u8], expected: ResponseError) {
    match round_trip(response) {
        Err(ClientError::Response(actual)) => assert_eq!(actual, expected),
        other => panic!("expected {expected:?}, got {other:?}"),
    }
}

const UNICODE_JSON: &str = r#"{"text":"中文🙂é","n":1}"#;

#[test]
fn multibyte_chunk_boundary_at_every_byte_matches_non_chunked() {
    let payload = UNICODE_JSON.as_bytes();
    let expected: serde_json::Value = serde_json::from_str(UNICODE_JSON).unwrap();
    assert_eq!(round_trip(&plain_response(payload)).unwrap(), expected);
    for split in 1..payload.len() {
        let response = chunked_response(&[&payload[..split], &payload[split..]]);
        match round_trip(&response) {
            Ok(value) => assert_eq!(value, expected, "split at byte {split}"),
            Err(err) => panic!("split at byte {split} failed: {err:?}"),
        }
    }
}

#[test]
fn multibyte_json_as_single_byte_chunks_parses() {
    let payload = UNICODE_JSON.as_bytes();
    let expected: serde_json::Value = serde_json::from_str(UNICODE_JSON).unwrap();
    let chunks: Vec<&[u8]> = payload.chunks(1).collect();
    assert_eq!(round_trip(&chunked_response(&chunks)).unwrap(), expected);
}

#[test]
fn chunk_extensions_and_uppercase_hex_sizes_are_accepted() {
    let response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7;ext=1\r\n{\"a\":1}\r\n0\r\n\r\n"
            .to_vec();
    assert_eq!(
        round_trip(&response).unwrap(),
        serde_json::json!({ "a": 1 })
    );
}

#[test]
fn truncated_chunk_is_classified() {
    let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nabc".to_vec();
    assert_classified(&response, ResponseError::ShortChunkBody);
}

#[test]
fn missing_chunk_size_terminator_is_classified() {
    let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5".to_vec();
    assert_classified(&response, ResponseError::UnterminatedChunks);
}

#[test]
fn overflowing_chunk_size_is_classified() {
    let response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10000000000000000\r\n".to_vec();
    assert_classified(&response, ResponseError::ChunkSizeOverflow);
}

#[test]
fn invalid_hex_chunk_size_is_classified() {
    for size_line in ["zz", "+5", "", "1g"] {
        let mut response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        response.extend_from_slice(size_line.as_bytes());
        response.extend_from_slice(b"\r\nabc\r\n0\r\n\r\n");
        assert_classified(&response, ResponseError::BadChunkSize);
    }
}

#[test]
fn chunk_data_without_crlf_is_classified() {
    let response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabXX0\r\n\r\n".to_vec();
    assert_classified(&response, ResponseError::MissingChunkCrlf);
}

#[test]
fn chunk_byte_length_cut_through_multibyte_is_classified() {
    // 声明 1 字节的块，但实际数据是「中」的前 1 个字节：必须报缺 CRLF，不能 panic 也不能吞掉。
    let response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n\xe4\xb8\xad\r\n0\r\n\r\n"
            .to_vec();
    assert_classified(&response, ResponseError::MissingChunkCrlf);
}

#[test]
fn invalid_utf8_success_body_is_classified() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n\xff\xfe".to_vec();
    assert_classified(&response, ResponseError::NotUtf8);
}

#[test]
fn invalid_utf8_in_chunked_success_body_is_classified() {
    let response = chunked_response(&[b"\xff", b"\xfe"]);
    assert_classified(&response, ResponseError::NotUtf8);
}

#[test]
fn missing_header_break_is_classified() {
    assert_classified(b"HTTP/1.1 200 OK\r\n", ResponseError::MissingHeaderBreak);
}

#[test]
fn non_utf8_error_body_still_reports_status_and_message() {
    let response =
        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\n\r\n\xff\xfe".to_vec();
    match round_trip(&response) {
        Err(ClientError::Status { code, body }) => {
            assert_eq!(code, "500");
            assert!(!body.is_empty());
        }
        other => panic!("expected status error, got {other:?}"),
    }
}

#[test]
fn chunked_error_body_keeps_status_and_message() {
    let body = r#"{"error":"草稿不存在"}"#.as_bytes();
    let mut response =
        b"HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n"
            .to_vec();
    response.extend_from_slice(&chunked_body(&[&body[..5], &body[5..]]));
    match round_trip(&response) {
        Err(ClientError::Status { code, body }) => {
            assert_eq!(code, "404");
            assert!(body.contains("草稿不存在"), "body was {body}");
        }
        other => panic!("expected status error, got {other:?}"),
    }
}

#[test]
fn content_length_does_not_consume_trailing_bytes() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}TRAILING".to_vec();
    assert_eq!(
        round_trip(&response).unwrap(),
        serde_json::json!({ "a": 1 })
    );
}

#[test]
fn chunked_success_stops_at_terminator() {
    let mut response = chunked_response(&[br#"{"a":1}"#]);
    response.extend_from_slice(b"AFTER-TERMINATOR");
    assert_eq!(
        round_trip(&response).unwrap(),
        serde_json::json!({ "a": 1 })
    );
}

#[test]
fn short_content_length_body_is_classified() {
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}".to_vec();
    assert_classified(
        &response,
        ResponseError::ShortBody {
            expected: 10,
            actual: 2,
        },
    );
}

#[test]
fn overflowing_content_length_is_classified() {
    let mut response = b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999\r\n\r\n".to_vec();
    response.extend_from_slice(b"{}");
    assert_classified(&response, ResponseError::BadContentLength);
}
