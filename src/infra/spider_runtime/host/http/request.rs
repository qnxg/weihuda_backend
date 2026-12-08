//! 校验并编码脚本 HTTP 请求，落实 origin、Header 和正文限制。

use super::super::super::{RuntimeErrorKind, error::HostError};
use super::protocol::{PreparedRequest, QueryValue, RequestSpec};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use reqwest::{
    Method, Url,
    header::{
        AUTHORIZATION, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE,
        COOKIE, HOST, HeaderMap, HeaderName, HeaderValue,
        PROXY_AUTHORIZATION, TE, TRAILER, TRANSFER_ENCODING, UPGRADE,
    },
};

/// 单个 URL 的最大 UTF-8 字节数。
const MAX_URL_BYTES: usize = 8 * 1024;
/// query 或 form 展开后允许的最大参数数量。
const MAX_PARAMETERS: usize = 64;
/// 单个请求允许由脚本声明的 Header 数量。
const MAX_HEADERS: usize = 32;
/// 单个脚本 Header 值允许的最大字节数。
const MAX_HEADER_VALUE_BYTES: usize = 8 * 1024;

pub(crate) fn prepare(
    spec: RequestSpec,
    policy: &super::super::super::ExecutionPolicy,
    cookie: Option<&str>,
    max_body_bytes: usize,
) -> Result<PreparedRequest, HostError> {
    if spec.url.len() > MAX_URL_BYTES {
        return Err(invalid("invalid_url"));
    }
    let mut url =
        Url::parse(&spec.url).map_err(|_| invalid("invalid_url"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid("invalid_url"));
    }
    append_query(&mut url, &spec.query)?;
    if url.as_str().len() > MAX_URL_BYTES {
        return Err(invalid("invalid_url"));
    }

    let origin = super::super::super::policy::extract_origin(&url)
        .ok_or_else(|| invalid("invalid_url"))?;
    if !policy.origins.contains(&origin) {
        return Err(HostError::new(
            RuntimeErrorKind::Policy,
            "origin_not_allowed",
        ));
    }

    let method = match spec.method {
        Some(method) => {
            if method != method.to_ascii_uppercase() {
                return Err(invalid("invalid_method"));
            }
            Method::from_bytes(method.as_bytes())
                .map_err(|_| invalid("invalid_method"))?
        }
        None => Method::GET,
    };

    if spec.headers.len() > MAX_HEADERS {
        return Err(invalid("too_many_headers"));
    }
    let mut headers = HeaderMap::new();
    for (name, value) in spec.headers {
        if value.len() > MAX_HEADER_VALUE_BYTES {
            return Err(invalid("invalid_header"));
        }
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid("invalid_header"))?;
        if is_forbidden_header(&name) {
            return Err(HostError::new(
                RuntimeErrorKind::Policy,
                "header_not_allowed",
            ));
        }
        let value = HeaderValue::from_str(&value)
            .map_err(|_| invalid("invalid_header"))?;
        headers.insert(name, value);
    }

    let body = match spec.body {
        Some(body) => {
            Some(encode_body(body, &mut headers, max_body_bytes)?)
        }
        None => None,
    };
    if let Some(cookie) = cookie {
        let value = HeaderValue::from_str(cookie).map_err(|_| {
            HostError::new(RuntimeErrorKind::Policy, "invalid_cookie")
        })?;
        headers.insert(COOKIE, value);
    }

    Ok(PreparedRequest {
        method,
        url,
        headers,
        body,
        response: spec.response,
    })
}

fn append_query(
    url: &mut Url,
    query: &std::collections::BTreeMap<String, QueryValue>,
) -> Result<(), HostError> {
    let mut count = 0;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            let additional = parameter_count(value);
            if additional > MAX_PARAMETERS - count {
                return Err(invalid("too_many_parameters"));
            }
            count += additional;
            value.for_each(|value| {
                pairs.append_pair(key, value);
            });
        }
    }
    Ok(())
}

fn encode_body(
    body: super::protocol::BodySpec,
    headers: &mut HeaderMap,
    max_body_bytes: usize,
) -> Result<Vec<u8>, HostError> {
    use super::protocol::BodySpec;

    let (bytes, content_type) = match body {
        BodySpec::Json(value) => (
            serde_json::to_vec(&value)
                .map_err(|_| invalid("invalid_json_body"))?,
            "application/json",
        ),
        BodySpec::Form(values) => {
            let mut count = 0;
            let mut pairs = Vec::new();
            for (key, value) in values {
                let additional = parameter_count(&value);
                if additional > MAX_PARAMETERS - count {
                    return Err(invalid("too_many_parameters"));
                }
                count += additional;
                match value {
                    QueryValue::One(value) => {
                        pairs.push((key, value))
                    }
                    QueryValue::Many(values) => {
                        pairs.extend(
                            values
                                .into_iter()
                                .map(|value| (key.clone(), value)),
                        );
                    }
                }
            }
            (
                serde_urlencoded::to_string(pairs)
                    .map_err(|_| invalid("invalid_form_body"))?
                    .into_bytes(),
                "application/x-www-form-urlencoded",
            )
        }
        BodySpec::Text(value) => {
            (value.into_bytes(), "text/plain; charset=utf-8")
        }
        BodySpec::BytesBase64(value) => (
            BASE64
                .decode(value)
                .map_err(|_| invalid("invalid_base64"))?,
            "application/octet-stream",
        ),
    };
    if bytes.len() > max_body_bytes {
        return Err(invalid("request_body_too_large"));
    }
    if !headers.contains_key(CONTENT_TYPE) {
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static(content_type),
        );
    }
    Ok(bytes)
}

fn parameter_count(value: &QueryValue) -> usize {
    match value {
        QueryValue::One(_) => 1,
        QueryValue::Many(values) => values.len(),
    }
}

fn is_forbidden_header(name: &HeaderName) -> bool {
    matches!(*name, AUTHORIZATION | PROXY_AUTHORIZATION | COOKIE)
        || is_forbidden_transport_header(name)
}

fn is_forbidden_transport_header(name: &HeaderName) -> bool {
    matches!(
        *name,
        HOST | CONTENT_LENGTH
            | CONNECTION
            | TRANSFER_ENCODING
            | UPGRADE
            | TE
            | TRAILER
    ) || name.as_str() == "proxy-connection"
}

fn invalid(code: &'static str) -> HostError {
    HostError::new(RuntimeErrorKind::InvalidRequest, code)
}
