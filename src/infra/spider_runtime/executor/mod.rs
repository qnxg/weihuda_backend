//! 管理有界任务队列、专用 worker 线程和执行任务的生命周期

use super::{
    ExecuteContext, ExecutionLimits, Script,
    host::http::transport::Transport, session::Termination,
};
use crate::infra::spider_runtime::{RuntimeError, RuntimeErrorKind};
use std::{sync::Arc, thread::JoinHandle, time::Instant};
use tokio::sync::{Mutex, Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

mod js;
mod worker;

pub(crate) enum JobKind {
    Validate,
    Execute(Box<ExecuteContext>),
}

pub(crate) struct Job {
    pub script: Arc<Script>,
    pub kind: JobKind,
    pub limits: ExecutionLimits,
    pub cancellation: CancellationToken,
    pub termination: Termination,
    /// 从公开 execute 调用开始计算，包含排队时间。
    pub deadline: Instant,
    pub output: oneshot::Sender<Result<Option<String>, RuntimeError>>,
}

/// 共享的有界任务队列和专用本地异步 worker。
pub(crate) struct Executor {
    sender: Option<mpsc::Sender<Job>>,
    shutdown: CancellationToken,
    workers: Vec<JoinHandle<()>>,
}

impl Executor {
    pub fn new(
        worker_count: usize,
        queue_capacity: usize,
        max_active_scripts: usize,
        max_concurrent_requests: usize,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, RuntimeError> {
        let mut runtimes = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let runtime =
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| {
                        RuntimeError::new(RuntimeErrorKind::Internal)
                    })?;
            runtimes.push(runtime);
        }
        let (sender, receiver) = mpsc::channel(queue_capacity);
        let receiver = Arc::new(Mutex::new(receiver));
        let active = Arc::new(Semaphore::new(max_active_scripts));
        let global_http =
            Arc::new(Semaphore::new(max_concurrent_requests));
        let shutdown = CancellationToken::new();
        let mut workers = Vec::with_capacity(worker_count);
        for (index, runtime) in runtimes.into_iter().enumerate() {
            let receiver = Arc::clone(&receiver);
            let active = Arc::clone(&active);
            let global_http = Arc::clone(&global_http);
            let transport = Arc::clone(&transport);
            let worker_shutdown = shutdown.clone();
            let spawn = std::thread::Builder::new()
                .name(format!("spider-runtime-{index}"))
                .spawn(move || {
                    worker::run(
                        runtime,
                        receiver,
                        active,
                        global_http,
                        transport,
                        worker_shutdown,
                    );
                });
            match spawn {
                Ok(handle) => workers.push(handle),
                Err(_) => {
                    shutdown.cancel();
                    drop(sender);
                    for worker in workers {
                        let _ = worker.join();
                    }
                    return Err(RuntimeError::new(
                        RuntimeErrorKind::Internal,
                    ));
                }
            }
        }
        Ok(Self {
            sender: Some(sender),
            shutdown,
            workers,
        })
    }

    pub async fn submit(
        &self,
        script: Arc<Script>,
        kind: JobKind,
        limits: ExecutionLimits,
    ) -> Result<Option<String>, RuntimeError> {
        let cancellation = self.shutdown.child_token();
        let termination = Termination::new();
        let _cancel_guard = CancelOnDrop(cancellation.clone());
        let (output, receiver) = oneshot::channel();
        let job = Job {
            script,
            kind,
            limits,
            cancellation,
            termination,
            deadline: Instant::now() + limits.execution_timeout,
            output,
        };
        let sender = self.sender.as_ref().ok_or_else(|| {
            RuntimeError::new(RuntimeErrorKind::Internal)
        })?;
        match sender.try_send(job) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                return Err(RuntimeError::new(
                    RuntimeErrorKind::Overloaded,
                ));
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return Err(RuntimeError::new(
                    RuntimeErrorKind::Internal,
                ));
            }
        }
        receiver.await.map_err(|_| {
            RuntimeError::new(RuntimeErrorKind::Internal)
        })?
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        self.shutdown.cancel();
        // 先关闭发送端，再等待 worker 完成取消和清理。
        self.sender.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
