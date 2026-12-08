//! 汇总运行时测试，并提供统一的配置、脚本和 Mock HTTP 传输工具。

use super::*;
use crate::infra::spider_runtime::{
    error::HostError,
    host::http::{
        protocol::{PreparedRequest, TransportResponse},
        transport::Transport,
    },
};
use async_trait::async_trait;
use reqwest::{
    StatusCode,
    header::{HeaderMap, HeaderValue},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

mod basic;
mod http;
mod limits;
mod promise;

pub fn script(source: &str) -> Arc<Script> {
    Arc::new(
        Script::new(
            "test.script",
            1,
            SCRIPT_PROTOCOL_VERSION,
            source,
        )
        .expect("valid test script"),
    )
}

pub fn config() -> RuntimeConfig {
    let default_limits = ExecutionLimits {
        execution_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_millis(500),
        ..ExecutionLimits::default()
    };
    RuntimeConfig {
        worker_count: 1,
        queue_capacity: 8,
        max_active_scripts: 8,
        max_concurrent_requests: 4,
        default_limits,
    }
}

pub fn runner() -> ScriptRunner {
    ScriptRunner::new(config()).expect("create test runner")
}

pub fn policy() -> ExecutionPolicy {
    ExecutionPolicy::new().with_origin(
        Origin::new("https://example.com").expect("valid origin"),
    )
}

pub struct MockTransport {
    requests: Mutex<Vec<PreparedRequest>>,
    responses: Mutex<VecDeque<Result<TransportResponse, HostError>>>,
}

impl MockTransport {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            responses: Mutex::new(VecDeque::new()),
        })
    }

    pub fn push_text(&self, body: &str) {
        self.push_response(
            StatusCode::OK,
            &[],
            body.as_bytes().to_vec(),
        );
    }

    pub fn push_response(
        &self,
        status: StatusCode,
        headers: &[(&'static str, &'static str)],
        body: Vec<u8>,
    ) {
        let mut header_map = HeaderMap::new();
        for (name, value) in headers {
            header_map.insert(*name, HeaderValue::from_static(value));
        }
        self.responses.lock().expect("mock lock").push_back(Ok(
            TransportResponse {
                status,
                headers: header_map,
                body,
            },
        ));
    }

    pub fn push_network_error(&self) {
        self.responses.lock().expect("mock lock").push_back(Err(
            HostError::new(
                RuntimeErrorKind::Network,
                "connect_failed",
            ),
        ));
    }

    pub fn requests(&self) -> MutexGuard<'_, Vec<PreparedRequest>> {
        self.requests.lock().expect("mock lock")
    }

    pub fn runner(self: &Arc<Self>) -> ScriptRunner {
        ScriptRunner::with_transport(config(), self.clone())
            .expect("create mock runner")
    }
}

#[async_trait]
impl Transport for MockTransport {
    async fn send(
        &self,
        request: PreparedRequest,
        max_response_bytes: usize,
    ) -> Result<TransportResponse, HostError> {
        self.requests.lock().expect("mock lock").push(request);
        let response = self
            .responses
            .lock()
            .expect("mock lock")
            .pop_front()
            .expect("one mock response per request")?;
        if response.body.len() > max_response_bytes {
            return Err(HostError::new(
                RuntimeErrorKind::Network,
                "response_too_large",
            ));
        }
        Ok(response)
    }
}
