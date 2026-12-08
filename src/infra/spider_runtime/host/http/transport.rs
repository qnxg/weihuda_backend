//! 抽象 HTTP 传输层，并实现基于 reqwest 的网络请求与响应读取。

use super::protocol::{PreparedRequest, TransportResponse};
use crate::infra::spider_runtime::{
    RuntimeErrorKind, error::HostError,
};
use async_trait::async_trait;
use reqwest::header::{CONTENT_TYPE, HeaderMap, LOCATION};

#[async_trait]
pub(crate) trait Transport: Send + Sync {
    async fn send(
        &self,
        request: PreparedRequest,
        max_response_bytes: usize,
    ) -> Result<TransportResponse, HostError>;
}

pub(crate) struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    pub fn new() -> Result<Self, HostError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent("weihuda-backend-dynamic-script/1")
            .build()
            .map_err(|_| {
                HostError::new(
                    RuntimeErrorKind::Internal,
                    "http_client_initialization_failed",
                )
            })?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Transport for ReqwestTransport {
    async fn send(
        &self,
        request: PreparedRequest,
        max_response_bytes: usize,
    ) -> Result<TransportResponse, HostError> {
        let mut builder = self
            .client
            .request(request.method, request.url)
            .headers(request.headers);
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let mut response =
            builder.send().await.map_err(network_error)?;
        if response
            .content_length()
            .is_some_and(|length| length > max_response_bytes as u64)
        {
            return Err(response_too_large());
        }
        let status = response.status();
        // 只保留脚本协议需要的两个响应头，避免保留无关的大型 HeaderMap。
        let headers = exposed_headers(response.headers());
        let mut body = Vec::new();
        while let Some(chunk) =
            response.chunk().await.map_err(network_error)?
        {
            if body.len().saturating_add(chunk.len())
                > max_response_bytes
            {
                return Err(response_too_large());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(TransportResponse {
            status,
            headers,
            body,
        })
    }
}

fn exposed_headers(source: &HeaderMap) -> HeaderMap {
    let mut result = HeaderMap::new();
    for name in [CONTENT_TYPE, LOCATION] {
        for value in source.get_all(&name).iter() {
            result.append(name.clone(), value.clone());
        }
    }
    result
}

fn network_error(error: reqwest::Error) -> HostError {
    let code = if error.is_timeout() {
        "request_timeout"
    } else if error.is_connect() {
        "connect_failed"
    } else {
        "connection_failed"
    };
    HostError::new(RuntimeErrorKind::Network, code)
}

fn response_too_large() -> HostError {
    HostError::new(RuntimeErrorKind::Network, "response_too_large")
}
