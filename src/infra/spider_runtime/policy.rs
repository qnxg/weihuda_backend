//! 单次脚本执行的配置

use super::{RuntimeError, RuntimeErrorKind};
use reqwest::Url;
use std::collections::HashSet;
use std::time::Duration;

/// 单次脚本执行的资源限制
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLimits {
    /// 单次脚本执行的总期限
    /// 默认 10 秒
    pub execution_timeout: Duration,

    /// 单个 HTTP 请求的超时时间
    /// 默认 5 秒
    pub request_timeout: Duration,

    /// 单个 QuickJS runtime 的最大内存
    /// 默认 32 MiB
    pub max_script_memory_bytes: usize,

    /// QuickJS 调用栈的最大字节数
    /// 默认 1 MiB
    pub max_script_stack_bytes: usize,

    /// 输入参数序列化后的最大字节数
    /// 默认 256 KiB
    pub max_args_bytes: usize,

    /// 单次执行允许的最大 HTTP 请求数
    /// 默认 32
    pub max_requests: usize,

    /// 单次执行允许的最大并发 HTTP 请求数
    /// 默认 8
    pub max_concurrent_requests: usize,

    /// 单个 HTTP 请求正文的最大字节数
    /// 默认 1 MiB
    pub max_request_body_bytes: usize,

    /// 单个 HTTP 响应正文的最大字节数
    /// 默认 8 MiB
    pub max_response_body_bytes: usize,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            execution_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(5),
            max_script_memory_bytes: 32 * 1024 * 1024,
            max_script_stack_bytes: 1024 * 1024,
            max_args_bytes: 256 * 1024,
            max_requests: 32,
            max_concurrent_requests: 8,
            max_request_body_bytes: 1024 * 1024,
            max_response_body_bytes: 8 * 1024 * 1024,
        }
    }
}

impl ExecutionLimits {
    pub(crate) fn validate(&self) -> bool {
        self.execution_timeout > Duration::ZERO
            && self.request_timeout > Duration::ZERO
            && self.max_script_memory_bytes > 0
            && self.max_script_stack_bytes > 0
            && self.max_args_bytes > 0
            && self.max_requests > 0
            && self.max_concurrent_requests > 0
            && self.max_request_body_bytes > 0
            && self.max_response_body_bytes > 0
    }
}

/// 规范化后的 HTTP(S) origin。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Origin(String);

impl Origin {
    pub fn new(value: &str) -> Result<Self, RuntimeError> {
        let url = Url::parse(value).map_err(|_| {
            RuntimeError::new(RuntimeErrorKind::Policy)
        })?;
        Self::from_absolute_url(&url).ok_or_else(|| {
            RuntimeError::new(RuntimeErrorKind::Policy)
        })
    }

    fn from_absolute_url(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || !url.path().is_empty() && url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let host = url.host_str()?;
        let mut origin = format!("{}://{}", url.scheme(), host);
        if let Some(port) = url.port() {
            origin.push(':');
            origin.push_str(&port.to_string());
        }
        Some(Self(origin))
    }

    fn from_request_url(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let host = url.host_str()?;
        let mut origin = format!("{}://{}", url.scheme(), host);
        if let Some(port) = url.port() {
            origin.push(':');
            origin.push_str(&port.to_string());
        }
        Some(Self(origin))
    }
}

/// 从请求 URL 中提取 origin
pub(crate) fn extract_origin(url: &Url) -> Option<Origin> {
    Origin::from_request_url(url)
}

/// 单次脚本执行的网络访问策略和资源限制
#[derive(Clone, Debug, Default)]
pub struct ExecutionPolicy {
    pub(crate) origins: HashSet<Origin>,
    pub(crate) limits: Option<ExecutionLimits>,
}

impl ExecutionPolicy {
    /// 默认不允许访问任何 origin，并使用 runner 的默认限制。
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_origin(mut self, origin: Origin) -> Self {
        self.origins.insert(origin);
        self
    }

    pub fn with_limits(mut self, limits: ExecutionLimits) -> Self {
        self.limits = Some(limits);
        self
    }
}
