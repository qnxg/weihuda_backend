//! 在专用 current-thread Tokio runtime 中调度任务，并执行总体超时与取消。

use super::{Job, JobKind, js};
use crate::infra::spider_runtime::{
    RuntimeError, RuntimeErrorKind, host::http::transport::Transport,
    session::ExecutionSession,
};
use std::{sync::Arc, time::Instant};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

type SharedReceiver = Arc<Mutex<mpsc::Receiver<Job>>>;

pub(super) fn run(
    runtime: tokio::runtime::Runtime,
    receiver: SharedReceiver,
    active: Arc<Semaphore>,
    global_http: Arc<Semaphore>,
    transport: Arc<dyn Transport>,
    shutdown: CancellationToken,
) {
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async move {
        loop {
            let Some(permit) =
                acquire_active(active.clone(), &shutdown).await
            else {
                return;
            };
            let job = tokio::select! {
                _ = shutdown.cancelled() => return,
                job = receive_job(&receiver) => job,
            };
            let Some(job) = job else {
                return;
            };
            let transport = Arc::clone(&transport);
            let global_http = Arc::clone(&global_http);
            tokio::task::spawn_local(async move {
                let _permit = permit;
                run_job(job, transport, global_http).await;
            });
        }
    });
}

async fn receive_job(receiver: &SharedReceiver) -> Option<Job> {
    receiver.lock().await.recv().await
}

async fn acquire_active(
    active: Arc<Semaphore>,
    shutdown: &CancellationToken,
) -> Option<OwnedSemaphorePermit> {
    tokio::select! {
        _ = shutdown.cancelled() => None,
        permit = active.acquire_owned() => permit.ok(),
    }
}

async fn run_job(
    job: Job,
    transport: Arc<dyn Transport>,
    global_http: Arc<Semaphore>,
) {
    let Job {
        script,
        kind,
        limits,
        cancellation,
        termination,
        deadline,
        output,
    } = job;
    let remaining =
        deadline.saturating_duration_since(Instant::now());
    let job_cancellation = cancellation.clone();
    let job_termination = termination.clone();
    let result = if remaining.is_zero() {
        Err(RuntimeError::new(RuntimeErrorKind::Timeout))
    } else {
        tokio::select! {
            _ = cancellation.cancelled() => {
                Err(termination.error().unwrap_or_else(|| {
                    RuntimeError::new(RuntimeErrorKind::Cancelled)
                }))
            }
            result = tokio::time::timeout(remaining, async move {
                match kind {
                    JobKind::Validate => {
                        js::validate(
                            script,
                            limits,
                            deadline,
                            job_cancellation.clone(),
                        )
                        .await
                        .map(|()| None)
                    }
                    JobKind::Execute(context) => {
                        let context = *context;
                        let session = ExecutionSession::new(
                            context.policy,
                            context.cookie,
                            limits,
                            transport,
                            global_http,
                            job_cancellation.clone(),
                            job_termination.clone(),
                            deadline,
                        );
                        js::execute(
                            script,
                            context.args,
                            limits,
                            session,
                        )
                        .await
                        .map(Some)
                    }
                }
            }) => {
                match result {
                    Ok(result) => {
                        if let Some(error) = termination.error() {
                            Err(error)
                        } else {
                            result
                        }
                    }
                    Err(_) => {
                        termination.set(RuntimeErrorKind::Timeout);
                        cancellation.cancel();
                        Err(termination.error().unwrap_or_else(|| {
                            RuntimeError::new(RuntimeErrorKind::Timeout)
                        }))
                    }
                }
            }
        }
    };
    let _ = output.send(result);
}
