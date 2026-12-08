//! 管理单次执行的状态

use super::{
    ExecutionLimits, ExecutionPolicy, RuntimeError, RuntimeErrorKind,
    error::HostError, host::http::transport::Transport,
};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// runner 共享的 HTTP 资源
#[derive(Clone)]
pub(crate) struct HttpResources {
    pub transport: Arc<dyn Transport>,
    pub global_http: Arc<Semaphore>,
}

impl HttpResources {
    pub fn new(
        transport: Arc<dyn Transport>,
        max_concurrent_requests: usize,
    ) -> Self {
        Self {
            transport,
            global_http: Arc::new(Semaphore::new(
                max_concurrent_requests,
            )),
        }
    }
}

/// 一次脚本执行的状态
pub(crate) struct ExecutionSession {
    pub policy: ExecutionPolicy,
    pub cookie: Option<String>,
    pub limits: ExecutionLimits,
    pub transport: Arc<dyn Transport>,
    pub global_http: Arc<Semaphore>,
    pub local_http: Arc<Semaphore>,
    pub cancellation: CancellationToken,
    termination: Termination,
    pub deadline: Instant,
    request_count: AtomicU64,
    active_requests: AtomicUsize,
}

impl ExecutionSession {
    pub fn new(
        policy: ExecutionPolicy,
        cookie: Option<String>,
        limits: ExecutionLimits,
        http: HttpResources,
        cancellation: CancellationToken,
        termination: Termination,
        deadline: Instant,
    ) -> Arc<Self> {
        Arc::new(Self {
            local_http: Arc::new(Semaphore::new(
                limits.max_concurrent_requests,
            )),
            policy,
            cookie,
            limits,
            transport: http.transport,
            global_http: http.global_http,
            cancellation,
            termination,
            deadline,
            request_count: AtomicU64::new(0),
            active_requests: AtomicUsize::new(0),
        })
    }

    /// 在 host function 被调用时开始统计
    pub fn begin_request(
        self: &Arc<Self>,
    ) -> Result<ActiveRequestGuard, HostError> {
        if self.cancellation.is_cancelled() {
            return Err(HostError::fatal(
                RuntimeErrorKind::Cancelled,
                "execution_cancelled",
            ));
        }
        let previous =
            self.request_count.fetch_add(1, Ordering::Relaxed);
        if previous >= self.limits.max_requests as u64 {
            self.terminate(RuntimeErrorKind::ResourceLimit);
            return Err(HostError::fatal(
                RuntimeErrorKind::ResourceLimit,
                "max_requests_exceeded",
            ));
        }
        self.active_requests.fetch_add(1, Ordering::Relaxed);
        Ok(ActiveRequestGuard {
            session: Arc::clone(self),
        })
    }

    pub fn has_active_requests(&self) -> bool {
        self.active_requests.load(Ordering::Relaxed) != 0
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn terminate(&self, kind: RuntimeErrorKind) {
        self.termination.set(kind);
        self.cancellation.cancel();
    }

    pub fn termination_error(&self) -> Option<RuntimeError> {
        self.termination.error()
    }
}

/// 记录原始错误原因
#[derive(Clone)]
pub(crate) struct Termination {
    error: Arc<OnceLock<RuntimeError>>,
}

impl Termination {
    pub fn new() -> Self {
        Self {
            error: Arc::new(OnceLock::new()),
        }
    }

    pub fn set(&self, kind: RuntimeErrorKind) {
        let _ = self.error.set(RuntimeError::new(kind));
    }

    pub fn error(&self) -> Option<RuntimeError> {
        self.error.get().copied()
    }
}

/// 用于宿主请求计数
pub(crate) struct ActiveRequestGuard {
    session: Arc<ExecutionSession>,
}

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        self.session.active_requests.fetch_sub(1, Ordering::Relaxed);
    }
}
