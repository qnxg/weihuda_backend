//! 执行入口，负责配置校验、任务提交和结果反序列化

#[cfg(test)]
use super::host::http::transport::Transport;
use super::{
    ExecutionLimits, ExecutionPolicy, RuntimeConfig, RuntimeError,
    RuntimeErrorKind, Script,
    executor::{Executor, JobKind},
    host::http::transport::ReqwestTransport,
};
use serde::de::DeserializeOwned;
use std::sync::Arc;

/// 单次脚本执行的各种参数
pub struct ExecuteContext {
    pub(crate) args: serde_json::Value,
    pub(crate) policy: ExecutionPolicy,
    pub(crate) cookie: Option<String>,
}

impl ExecuteContext {
    pub fn new(args: serde_json::Value) -> Self {
        Self {
            args,
            policy: ExecutionPolicy::new(),
            cookie: None,
        }
    }

    pub fn with_policy(mut self, policy: ExecutionPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn with_cookie(mut self, cookie: impl Into<String>) -> Self {
        self.cookie = Some(cookie.into());
        self
    }
}

impl std::fmt::Debug for ExecuteContext {
    fn fmt(
        &self,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        f.debug_struct("ExecuteContext")
            .field("args", &"<redacted>")
            .field("policy", &self.policy)
            .field("has_cookie", &self.cookie.is_some())
            .finish()
    }
}

/// 可并发复用的异步脚本执行器。
///
/// QuickJS 对象不能共享，但 `Arc<ScriptRunner>` 可以
pub struct ScriptRunner {
    config: RuntimeConfig,
    executor: Executor,
}

impl ScriptRunner {
    pub fn new(config: RuntimeConfig) -> Result<Self, RuntimeError> {
        config.validate()?;
        let transport = Arc::new(
            ReqwestTransport::new()
                .map_err(|error| error.into_runtime_error())?,
        );
        Ok(Self {
            executor: Executor::new(
                config.worker_count,
                config.queue_capacity,
                config.max_active_scripts,
                config.max_concurrent_requests,
                transport,
            )?,
            config,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_transport(
        config: RuntimeConfig,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, RuntimeError> {
        config.validate()?;
        Ok(Self {
            executor: Executor::new(
                config.worker_count,
                config.queue_capacity,
                config.max_active_scripts,
                config.max_concurrent_requests,
                transport,
            )?,
            config,
        })
    }

    /// 脚本检查
    pub async fn validate(
        &self,
        script: Arc<Script>,
    ) -> Result<(), RuntimeError> {
        self.executor
            .submit(
                script,
                JobKind::Validate,
                self.config.default_limits,
            )
            .await
            .map(|_| ())
    }

    pub async fn execute<T>(
        &self,
        script: Arc<Script>,
        context: ExecuteContext,
    ) -> Result<T, RuntimeError>
    where
        T: DeserializeOwned,
    {
        let limits = self.resolve_limits(context.policy.limits)?;
        let args_size = serde_json::to_vec(&context.args)
            .map_err(|_| {
                RuntimeError::new(RuntimeErrorKind::InvalidRequest)
            })?
            .len();
        if args_size > limits.max_args_bytes {
            return Err(RuntimeError::new(
                RuntimeErrorKind::ResourceLimit,
            ));
        }
        let output = self
            .executor
            .submit(
                script,
                JobKind::Execute(Box::new(context)),
                limits,
            )
            .await?
            .ok_or_else(|| {
                RuntimeError::new(RuntimeErrorKind::Internal)
            })?;
        serde_json::from_str(&output).map_err(|_| {
            RuntimeError::new(RuntimeErrorKind::ResultTypeMismatch)
        })
    }

    fn resolve_limits(
        &self,
        requested: Option<ExecutionLimits>,
    ) -> Result<ExecutionLimits, RuntimeError> {
        let limits = requested.unwrap_or(self.config.default_limits);
        if !limits.validate() {
            return Err(RuntimeError::new(
                RuntimeErrorKind::ResourceLimit,
            ));
        }
        Ok(limits)
    }
}
