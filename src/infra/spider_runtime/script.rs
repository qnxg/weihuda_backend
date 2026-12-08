//! 定义脚本相关结构

use super::{RuntimeError, RuntimeErrorKind};

/// 当前的协议版本。
pub const SCRIPT_PROTOCOL_VERSION: u32 = 1;

/// 不可变的脚本结构体
///
/// 建议通过 `Arc<Script>` 共享脚本。
pub struct Script {
    id: String,
    version: u32,
    protocol_version: u32,
    source: String,
}

impl Script {
    pub fn new(
        id: impl Into<String>,
        version: u32,
        protocol_version: u32,
        source: impl Into<String>,
    ) -> Result<Self, RuntimeError> {
        let id = id.into();
        let source = source.into();
        if protocol_version != SCRIPT_PROTOCOL_VERSION
            || source.trim().is_empty()
        {
            return Err(RuntimeError::new(
                RuntimeErrorKind::InvalidScript,
            ));
        }
        Ok(Self {
            id,
            version,
            protocol_version,
            source,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn protocol_version(&self) -> u32 {
        self.protocol_version
    }

    pub(crate) fn source(&self) -> &str {
        &self.source
    }
}

impl std::fmt::Debug for Script {
    fn fmt(
        &self,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        f.debug_struct("Script")
            .field("id", &self.id)
            .field("version", &self.version)
            .field("protocol_version", &self.protocol_version)
            .finish()
    }
}
