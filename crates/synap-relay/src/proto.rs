//! 线上协议：REST JSON + WebSocket JSON 文本帧。
//!
//! `SyncId` 走 hex，密文帧走 base64。头部加密在帧内，中继只见不透明字节。

use base64::Engine;
use serde::{Deserialize, Serialize};
use synap_sync::SyncId;

pub fn id_to_hex(id: &SyncId) -> String {
    hex::encode(id.as_bytes())
}

pub fn id_from_hex(s: &str) -> Result<SyncId, String> {
    let bytes = hex::decode(s).map_err(|e| format!("bad id hex: {e}"))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "bad id length, want 32 bytes".to_string())?;
    Ok(SyncId::from_bytes(arr))
}

fn b64e(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn b64d(s: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|e| format!("bad base64: {e}"))
}

// ---- REST ----

#[derive(Debug, Serialize)]
pub struct RootResponse {
    /// `blockset` 根的 hex。空库是 null。
    pub root: Option<String>,
    /// 这棵树上的身份个数。
    pub count: u64,
}

#[derive(Debug, Deserialize)]
pub struct NodesBody {
    pub hashes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeJson {
    pub hash: String,
    pub body: String,
}

#[derive(Debug, Serialize)]
pub struct NodesResponse {
    pub nodes: Vec<NodeJson>,
}

pub fn hash_from_hex(text: &str) -> Result<[u8; 32], String> {
    let bytes = hex::decode(text).map_err(|err| format!("bad hash hex: {err}"))?;
    bytes
        .try_into()
        .map_err(|_| "bad hash length, want 32 bytes".to_string())
}

#[derive(Debug, Deserialize)]
pub struct PutBody {
    pub frames: Vec<FrameJson>,
}

#[derive(Debug, Serialize)]
pub struct PutResponse {
    pub accepted: usize,
}

#[derive(Debug, Deserialize)]
pub struct FetchBody {
    pub ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct FetchResponse {
    pub frames: Vec<FrameJson>,
}

/// 一帧密文：id hex + frame base64。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameJson {
    pub id: String,
    pub frame: String,
}

impl FrameJson {
    pub fn encode(id: &SyncId, frame: &[u8]) -> Self {
        Self {
            id: id_to_hex(id),
            frame: b64e(frame),
        }
    }

    pub fn decode(&self) -> Result<(SyncId, Vec<u8>), String> {
        Ok((id_from_hex(&self.id)?, b64d(&self.frame)?))
    }
}

// ---- WebSocket：比 blockset 树 + 长连接实时推送 ----
//
// 一轮：Hello → Root → NodesReq → Nodes → Batch / WantReq。
// 实时是可选的第二层：客户端发 `Subscribe`，服务端回 `Subscribed`，
// 之后连接保持打开；任何新帧入库都会以 unsolicited `Batch` 推给已订阅连接。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum WsMsg {
    /// 你好。`root` 是我的 `blockset` 根，空库不带。
    Hello { root: Option<String> },
    /// 我的 `blockset` 根。`durable` 说明中继重启后数据还在不在，不知道就不带。
    Root {
        root: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        durable: Option<bool>,
    },
    /// 这些节点给我。
    NodesReq { hashes: Vec<String> },
    /// 要到的节点。
    Nodes { nodes: Vec<NodeJson> },
    /// 这些 ID 我缺，给我帧。
    WantReq { ids: Vec<String> },
    /// `WantReq` 的独立应答，不与实时推送混用。
    Frames { frames: Vec<FrameJson> },
    /// 帧批次（幂等，重复无害；订阅后服务端可主动推送）。
    Batch { frames: Vec<FrameJson> },
    /// 收到一批。
    Ack { accepted: usize },
    /// 一轮结束（不断开；已订阅连接继续收推送）。
    Done {},
    /// 长连接订阅实时推送。
    Subscribe {},
    /// 订阅确认。
    Subscribed {},
    /// 应用层心跳。
    Ping {},
    /// 心跳回包。
    Pong {},
    /// 推送缓冲溢出：发 Hello 重新对账。
    Stale {},
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_json_round_trip() {
        let id = SyncId::from_bytes([7; 32]);
        let f = FrameJson::encode(&id, b"opaque");
        let (rid, raw) = f.decode().unwrap();
        assert_eq!(rid, id);
        assert_eq!(raw, b"opaque");
    }

    #[test]
    fn node_json_round_trip() {
        let node = NodeJson {
            hash: hex::encode([3u8; 32]),
            body: b64e(&[1, 2, 3]),
        };
        let text = serde_json::to_string(&node).unwrap();
        let back: NodeJson = serde_json::from_str(&text).unwrap();
        assert_eq!(b64d(&back.body).unwrap(), vec![1, 2, 3]);
    }
}
