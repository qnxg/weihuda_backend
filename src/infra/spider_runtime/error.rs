//! 定义对外的运行时错误分类和宿主调用的内部错误

use std::fmt::{Display, Formatter};

/// 动态脚本运行时的错误分类
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeErrorKind {
    InvalidScript,
    InvalidRequest,
    ScriptException,
    ScriptFailure,
    InvalidResult,
    ResultTypeMismatch,
    Network,
    Policy,
    Timeout,
    ResourceLimit,
    Cancelled,
    Overloaded,
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeError {
    kind: RuntimeErrorKind,
}

impl RuntimeError {
    pub(crate) fn new(kind: RuntimeErrorKind) -> Self {
        Self { kind }
    }

    pub fn kind(self) -> RuntimeErrorKind {
        self.kind
    }
}

impl Display for RuntimeError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "dynamic script runtime error: {:?}", self.kind)
    }
}

impl std::error::Error for RuntimeError {}

/// 可以转换为 JavaScript 结构化 rejection 的宿主错误
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostError {
    pub kind: RuntimeErrorKind,
    pub code: &'static str,
    /// 终止性错误会取消整个执行，不能由脚本捕获后继续运行
    pub fatal: bool,
}

impl HostError {
    pub fn new(kind: RuntimeErrorKind, code: &'static str) -> Self {
        Self {
            kind,
            code,
            fatal: false,
        }
    }

    pub fn fatal(kind: RuntimeErrorKind, code: &'static str) -> Self {
        Self {
            kind,
            code,
            fatal: true,
        }
    }

    pub fn into_runtime_error(self) -> RuntimeError {
        RuntimeError::new(self.kind)
    }
}
