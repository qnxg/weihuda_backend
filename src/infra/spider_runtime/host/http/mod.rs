//! 编排宿主 HTTP 调用，负责并发与期限控制、响应转换和结构化错误返回。

use self::protocol::{
    RequestSpec, ResponseBody, ResponseData, ResponseKind,
};
use crate::infra::spider_runtime::{
    RuntimeErrorKind,
    error::HostError,
    session::{ActiveRequestGuard, ExecutionSession},
};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use reqwest::{
    Url,
    header::{CONTENT_TYPE, HeaderMap, HeaderName, LOCATION},
};
use serde::Serialize;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) mod protocol;
mod request;
pub(crate) mod transport;

/// 单个暴露给脚本的响应 Header 值最大字节数。
const MAX_RESPONSE_HEADER_BYTES: usize = 8 * 1024;

#[derive(Serialize)]
struct HostCallOutput {
    response: Option<ResponseData>,
    error: Option<HostErrorOutput>,
}

#[derive(Serialize)]
struct HostErrorOutput {
    kind: &'static str,
    code: &'static str,
}

impl HostCallOutput {
    fn response(response: ResponseData) -> Self {
        Self {
            response: Some(response),
            error: None,
        }
    }

    fn error(error: HostError) -> Self {
        Self {
            response: None,
            error: Some(HostErrorOutput {
                kind: error_kind(error.kind),
                code: error.code,
            }),
        }
    }
}

/// 原始宿主入口始终返回一个 JSON 字符串；JS prelude 再把它
/// 转换为响应对象或结构化 Promise rejection。
pub(crate) async fn execute_raw(
    session: Arc<ExecutionSession>,
    input: String,
    request_guard: Result<ActiveRequestGuard, HostError>,
) -> String {
    let result = match request_guard {
        Ok(guard) => {
            let result = execute(session.clone(), input).await;
            drop(guard);
            result
        }
        Err(error) => Err(error),
    };
    let output = match result {
        Ok(response) => HostCallOutput::response(response),
        Err(error) => {
            if error.fatal {
                session.terminate(error.kind);
            }
            HostCallOutput::error(error)
        }
    };
    serde_json::to_string(&output).unwrap_or_else(|_| {
        r#"{"response":null,"error":{"kind":"runtime","code":"host_serialization_failed"}}"#
            .to_owned()
    })
}

async fn execute(
    session: Arc<ExecutionSession>,
    input: String,
) -> Result<ResponseData, HostError> {
    let spec: RequestSpec =
        serde_json::from_str(&input).map_err(|_| {
            HostError::new(
                RuntimeErrorKind::InvalidRequest,
                "invalid_request_spec",
            )
        })?;
    let prepared = request::prepare(
        spec,
        &session.policy,
        session.cookie.as_deref(),
        session.limits.max_request_body_bytes,
    )?;
    let response_kind = prepared.response;
    let request_url = prepared.url.clone();

    let _local = acquire_permit(
        session.local_http.clone(),
        &session.cancellation,
    )
    .await?;
    let _global = acquire_permit(
        session.global_http.clone(),
        &session.cancellation,
    )
    .await?;
    let remaining = session.remaining();
    if remaining.is_zero() {
        return Err(HostError::fatal(
            RuntimeErrorKind::Timeout,
            "execution_timeout",
        ));
    }
    let request_timeout =
        remaining.min(session.limits.request_timeout);
    let request = prepared;
    let response = tokio::select! {
        _ = session.cancellation.cancelled() => {
            return Err(HostError::fatal(
                RuntimeErrorKind::Cancelled,
                "execution_cancelled",
            ));
        }
        result = tokio::time::timeout(
            request_timeout,
            session.transport.send(
                request,
                session.limits.max_response_body_bytes,
            ),
        ) => {
            match result {
                Ok(result) => result?,
                Err(_) => {
                    return Err(HostError::new(
                        RuntimeErrorKind::Network,
                        "request_timeout",
                    ));
                }
            }
        }
    };

    convert_response(response, response_kind, &request_url)
}

async fn acquire_permit(
    semaphore: Arc<Semaphore>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<OwnedSemaphorePermit, HostError> {
    tokio::select! {
        _ = cancellation.cancelled() => {
            Err(HostError::fatal(
                RuntimeErrorKind::Cancelled,
                "execution_cancelled",
            ))
        }
        permit = semaphore.acquire_owned() => {
            permit.map_err(|_| {
                HostError::fatal(
                    RuntimeErrorKind::Internal,
                    "http_semaphore_closed",
                )
            })
        }
    }
}

fn convert_response(
    response: self::protocol::TransportResponse,
    kind: ResponseKind,
    request_url: &Url,
) -> Result<ResponseData, HostError> {
    let content_type =
        response_header(&response.headers, CONTENT_TYPE)?;
    let location = response_header(&response.headers, LOCATION)?
        .map(|location| {
            request_url
                .join(&location)
                .map(|url| url.to_string())
                .map_err(|_| invalid_response_header())
        })
        .transpose()?;
    let body = match kind {
        ResponseKind::Text => ResponseBody::Text(
            String::from_utf8(response.body).map_err(|_| {
                HostError::new(
                    RuntimeErrorKind::Network,
                    "invalid_text_response",
                )
            })?,
        ),
        ResponseKind::Bytes => {
            ResponseBody::BytesBase64(BASE64.encode(response.body))
        }
    };
    Ok(ResponseData {
        status: response.status.as_u16(),
        content_type,
        location,
        body,
    })
}

fn response_header(
    headers: &HeaderMap,
    name: HeaderName,
) -> Result<Option<String>, HostError> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some()
        || value.len() > MAX_RESPONSE_HEADER_BYTES
    {
        return Err(invalid_response_header());
    }
    value
        .to_str()
        .map(|value| Some(value.to_owned()))
        .map_err(|_| invalid_response_header())
}

fn invalid_response_header() -> HostError {
    HostError::new(
        RuntimeErrorKind::Network,
        "invalid_response_header",
    )
}

fn error_kind(kind: RuntimeErrorKind) -> &'static str {
    match kind {
        RuntimeErrorKind::InvalidRequest => "invalid_request",
        RuntimeErrorKind::Network => "network",
        RuntimeErrorKind::Policy => "policy",
        _ => "runtime",
    }
}
