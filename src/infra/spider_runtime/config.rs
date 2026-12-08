//! 进程级运行时配置

use super::{ExecutionLimits, RuntimeError, RuntimeErrorKind};

/// 进程级脚本执行器配置
#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    /// 真正并行执行 JS CPU 工作的专用线程数
    /// 默认取可用并行度和 4 的较小值
    pub worker_count: usize,

    /// 等待开始执行的脚本任务容量，不包含正在执行的任务
    /// 默认 64，队列已满时立即返回 Overloaded
    pub queue_capacity: usize,

    /// 已经开始但尚未完成的脚本数，包括等待 HTTP 的脚本
    /// 默认 32，该名额在任务清理完成后才释放
    pub max_active_scripts: usize,

    /// 整个 runner 允许同时处于在途状态的 HTTP 请求总数
    /// 默认 32，所有脚本共享该额度
    pub max_concurrent_requests: usize,

    /// 调用方未提供 ExecutionLimits 时使用的逐脚本限制
    /// 默认使用 ExecutionLimits::default()
    pub default_limits: ExecutionLimits,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        let worker_count = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(4);
        Self {
            worker_count,
            queue_capacity: 64,
            max_active_scripts: 32,
            max_concurrent_requests: 32,
            default_limits: ExecutionLimits::default(),
        }
    }
}

impl RuntimeConfig {
    pub(crate) fn validate(&self) -> Result<(), RuntimeError> {
        if self.worker_count == 0
            || self.queue_capacity == 0
            || self.max_active_scripts < self.worker_count
            || self.max_concurrent_requests == 0
            || !self.default_limits.validate()
        {
            return Err(RuntimeError::new(
                RuntimeErrorKind::Internal,
            ));
        }
        Ok(())
    }
}
