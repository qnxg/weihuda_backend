//! 定义 JS 请求与响应协议，以及 Rust 内部的 HTTP 传输数据结构。

use reqwest::Method;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestSpec {
    #[serde(default)]
    pub method: Option<String>,
    pub url: String,
    #[serde(default)]
    pub query: BTreeMap<String, QueryValue>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<BodySpec>,
    #[serde(default)]
    pub response: ResponseKind,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum QueryValue {
    One(String),
    Many(Vec<String>),
}

impl QueryValue {
    pub fn for_each(&self, mut f: impl FnMut(&str)) {
        match self {
            Self::One(value) => f(value),
            Self::Many(values) => {
                for value in values {
                    f(value);
                }
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub(crate) enum BodySpec {
    Json(serde_json::Value),
    Form(BTreeMap<String, QueryValue>),
    Text(String),
    BytesBase64(String),
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResponseKind {
    #[default]
    Text,
    Bytes,
}

#[derive(Debug, Serialize)]
pub(crate) struct ResponseData {
    pub status: u16,
    pub content_type: Option<String>,
    pub location: Option<String>,
    pub body: ResponseBody,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub(crate) enum ResponseBody {
    Text(String),
    BytesBase64(String),
}

#[derive(Debug)]
pub(crate) struct PreparedRequest {
    pub method: Method,
    pub url: reqwest::Url,
    pub headers: reqwest::header::HeaderMap,
    pub body: Option<Vec<u8>>,
    pub response: ResponseKind,
}

#[derive(Debug)]
pub(crate) struct TransportResponse {
    pub status: reqwest::StatusCode,
    pub headers: reqwest::header::HeaderMap,
    pub body: Vec<u8>,
}
