//! 中继这条路会出什么事，每件事一个稳定的代码。
//!
//! 界面只认代码；`detail` 给日志看，不含地址和凭据。
use serde::{Serialize, Serializer};
use synap_engine::SyncRefusal;
use tokio_tungstenite::tungstenite;

/// 出了哪一类事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// 地址或密钥的写法就不对。
    Address,
    /// 连不上：没开、没网、域名不对、超时。
    Unreachable,
    /// 证书没有通过验证。
    Tls,
    /// 中继要密钥，或密钥不对。
    Unauthorized,
    /// 那边有人应答，但不是 Synap 中继。
    NotRelay,
    /// 中继自己的存储不可用。
    RelayStorage,
    /// 连上以后断开。
    Interrupted,
    /// 中继里的内容不属于这份资料库，整批拒收，也没有往上写。
    Foreign,
    /// 对账里收到不合规则的东西。
    Protocol,
    /// 差异超过一次对账能处理的量。
    TooLarge,
    /// 本机资料库读写失败。
    Storage,
}

impl FaultKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Unreachable => "unreachable",
            Self::Tls => "tls",
            Self::Unauthorized => "unauthorized",
            Self::NotRelay => "not_a_relay",
            Self::RelayStorage => "relay_storage",
            Self::Interrupted => "interrupted",
            Self::Foreign => "foreign",
            Self::Protocol => "protocol",
            Self::TooLarge => "too_large",
            Self::Storage => "storage",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    detail: String,
}

impl Fault {
    pub(crate) fn new(kind: FaultKind, detail: impl std::fmt::Display) -> Self {
        Self {
            kind,
            detail: detail.to_string(),
        }
    }

    /// 握手没有成功。
    pub(crate) fn connect(err: tungstenite::Error) -> Self {
        let kind = match &err {
            tungstenite::Error::Http(response) => match response.status().as_u16() {
                401 | 403 => FaultKind::Unauthorized,
                500.. => FaultKind::Unreachable,
                _ => FaultKind::NotRelay,
            },
            tungstenite::Error::Tls(_) => FaultKind::Tls,
            tungstenite::Error::Io(err)
                if err
                    .get_ref()
                    .is_some_and(|inner| inner.is::<rustls::Error>()) =>
            {
                FaultKind::Tls
            }
            tungstenite::Error::Io(_) => FaultKind::Unreachable,
            _ => FaultKind::NotRelay,
        };
        // rustls 的说明里带主机名，只留类别。
        if kind == FaultKind::Tls {
            return Self::new(kind, "the relay certificate was not accepted");
        }
        Self::new(kind, err)
    }

    /// 本机资料库不做这件事。`rejected` 说明在这一步被拒意味着什么。
    pub(crate) fn refused(err: &synap_surface::LibraryError, rejected: FaultKind) -> Self {
        let kind = match SyncRefusal::from(err) {
            SyncRefusal::Storage => FaultKind::Storage,
            SyncRefusal::TooLarge => FaultKind::TooLarge,
            SyncRefusal::Rejected => rejected,
        };
        Self::new(kind, &err.message)
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.detail)
    }
}

impl std::error::Error for Fault {}

impl Serialize for Fault {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.kind.code())
    }
}
