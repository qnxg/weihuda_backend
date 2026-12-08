//! 使用 Mock 传输测试 HTTP 编解码、访问策略、错误传播与动态并发。

use super::{MockTransport, policy, script};
use crate::infra::spider_runtime::{
    ExecuteContext, RuntimeErrorKind,
};
use reqwest::{StatusCode, header::COOKIE};
use serde_json::{Value, json};

#[tokio::test]
async fn http_request_uses_policy_and_returns_typed_output() {
    let transport = MockTransport::new();
    transport.push_response(
        StatusCode::OK,
        &[("content-type", "application/json")],
        br#"{"items":[1,2]}"#.to_vec(),
    );
    let runner = transport.runner();
    let script = script(
        r#"
        async function main({ args }) {
            const response = await spider.request({
                url: "https://example.com/api",
                query: { id: String(args.id), tag: ["a", "b"] },
                headers: { "Accept": "application/json" },
            });
            return { result: JSON.parse(response.body.data).items };
        }
        "#,
    );
    let output = runner
        .execute::<Vec<u32>>(
            script,
            ExecuteContext::new(json!({ "id": 7 }))
                .with_policy(policy())
                .with_cookie("session=privacy-sentinel"),
        )
        .await
        .expect("HTTP result");
    assert_eq!(output, vec![1, 2]);

    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/api");
    assert_eq!(requests[0].url.query_pairs().count(), 3);
    assert_eq!(
        requests[0].headers.get(COOKIE).unwrap(),
        "session=privacy-sentinel"
    );
}

#[tokio::test]
async fn network_errors_can_be_caught_or_restored_by_rust() {
    let transport = MockTransport::new();
    transport.push_network_error();
    let runner = transport.runner();
    let caught = script(
        r#"
        async function main() {
            try {
                await spider.request({ url: "https://example.com/fail" });
            } catch (error) {
                return { result: error.code === "connect_failed" };
            }
            return { result: false };
        }
        "#,
    );
    let output = runner
        .execute::<bool>(
            caught,
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .expect("caught network error");
    assert!(output);

    let transport = MockTransport::new();
    transport.push_network_error();
    let runner = transport.runner();
    let uncaught = script(
        "async function main() { await spider.request({ url: 'https://example.com/fail' }); }",
    );
    assert_eq!(
        runner
            .execute::<Value>(
                uncaught,
                ExecuteContext::new(json!({})).with_policy(policy()),
            )
            .await
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Network
    );
}

#[tokio::test]
async fn promise_all_supports_bounded_dynamic_parallelism() {
    let transport = MockTransport::new();
    for body in ["1", "2", "3"] {
        transport.push_text(body);
    }
    let runner = transport.runner();
    let script = script(
        r#"
        async function main({ args }) {
            const responses = await Promise.all(args.ids.map((id) =>
                spider.request({ url: "https://example.com/" + id })
            ));
            return {
                result: responses.map((response) =>
                    Number(response.body.data)
                ),
            };
        }
        "#,
    );
    let output = runner
        .execute::<Vec<u32>>(
            script,
            ExecuteContext::new(json!({ "ids": [1, 2, 3] }))
                .with_policy(policy()),
        )
        .await
        .expect("parallel output");
    assert_eq!(output, vec![1, 2, 3]);
}

#[tokio::test]
async fn redirect_location_is_resolved_without_being_followed() {
    let transport = MockTransport::new();
    transport.push_response(
        StatusCode::FOUND,
        &[("location", "/next?ticket=test")],
        Vec::new(),
    );
    let runner = transport.runner();
    let script = script(
        r#"
        async function main() {
            const response = await spider.request({
                url: "https://example.com/start",
            });
            return {
                result: {
                    status: response.status,
                    location: response.location,
                },
            };
        }
        "#,
    );
    let output = runner
        .execute::<Value>(
            script,
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .expect("redirect response");
    assert_eq!(output["status"], 302);
    assert_eq!(
        output["location"],
        "https://example.com/next?ticket=test"
    );
}

#[tokio::test]
async fn origin_policy_denies_unlisted_destinations() {
    let transport = MockTransport::new();
    let runner = transport.runner();
    let script = script(
        "async function main() { await spider.request({ url: 'https://other.example/data' }); }",
    );
    assert_eq!(
        runner
            .execute::<Value>(
                script,
                ExecuteContext::new(json!({})).with_policy(policy()),
            )
            .await
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Policy
    );
    assert!(transport.requests().is_empty());

    let no_network = super::script(
        "async function main() { await spider.request({ url: 'https://example.com/data' }); }",
    );
    assert_eq!(
        runner
            .execute::<Value>(
                no_network,
                ExecuteContext::new(json!({}))
            )
            .await
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Policy
    );
}

#[tokio::test]
async fn final_url_length_is_checked_after_appending_query() {
    let transport = MockTransport::new();
    let runner = transport.runner();
    let script = script(
        r#"
        async function main() {
            await spider.request({
                url: "https://example.com/data",
                query: { value: "x".repeat(9000) },
            });
        }
        "#,
    );
    let error = runner
        .execute::<Value>(
            script,
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::InvalidRequest);
    assert!(transport.requests().is_empty());
}

#[tokio::test]
async fn cookie_is_forwarded_to_every_allowed_origin() {
    use crate::infra::spider_runtime::Origin;

    let transport = MockTransport::new();
    transport.push_text("first");
    transport.push_text("second");
    let runner = transport.runner();
    let policy = policy()
        .with_origin(Origin::new("https://other.example").unwrap());
    let script = script(
        r#"
        async function main() {
            await spider.request({ url: "https://example.com/first" });
            await spider.request({ url: "https://other.example/second" });
            return { result: true };
        }
        "#,
    );
    runner
        .execute::<bool>(
            script,
            ExecuteContext::new(json!({}))
                .with_policy(policy)
                .with_cookie("secret"),
        )
        .await
        .expect("both origins are allowed");
    let requests = transport.requests();
    assert_eq!(requests[0].headers.get(COOKIE).unwrap(), "secret");
    assert_eq!(requests[1].headers.get(COOKIE).unwrap(), "secret");
}

#[tokio::test]
async fn binary_response_uses_base64() {
    let transport = MockTransport::new();
    transport.push_response(StatusCode::OK, &[], b"hello".to_vec());
    let runner = transport.runner();
    let script = script(
        r#"
        async function main() {
            const response = await spider.request({
                url: "https://example.com/file",
                response: "bytes",
            });
            return { result: response.body.data };
        }
        "#,
    );
    let output = runner
        .execute::<String>(
            script,
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .expect("binary response");
    assert_eq!(output, "aGVsbG8=");
}

#[tokio::test]
async fn execute_context_debug_redacts_args_and_credentials() {
    let context =
        ExecuteContext::new(json!({ "secret": "secret-arg" }))
            .with_policy(policy())
            .with_cookie("secret-token");
    let debug = format!("{context:?}");
    assert!(!debug.contains("secret-token"));
    assert!(!debug.contains("secret-arg"));
}

#[tokio::test]
async fn unfinished_http_request_invalidates_a_successful_result() {
    let transport = MockTransport::new();
    transport.push_text("unused");
    let runner = transport.runner();
    let script = script(
        r#"
        function main() {
            spider.request({ url: "https://example.com/pending" });
            return { result: true };
        }
        "#,
    );
    let error = runner
        .execute::<bool>(
            script,
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::InvalidResult);
}

#[tokio::test]
async fn request_bodies_are_encoded_by_rust() {
    let transport = MockTransport::new();
    for _ in 0..3 {
        transport.push_text("");
    }
    let runner = transport.runner();
    let script = script(
        r#"
        async function main() {
            await spider.request({
                method: "POST",
                url: "https://example.com/json",
                body: { type: "json", value: { enabled: true } },
            });
            await spider.request({
                method: "POST",
                url: "https://example.com/form",
                body: {
                    type: "form",
                    value: { a: ["1", "2"], b: "x" },
                },
            });
            await spider.request({
                method: "POST",
                url: "https://example.com/bytes",
                body: { type: "bytes_base64", value: "aGVsbG8=" },
            });
            return { result: true };
        }
        "#,
    );
    runner
        .execute::<bool>(
            script,
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .expect("encoded request bodies");
    let requests = transport.requests();
    assert_eq!(
        requests[0].body.as_deref(),
        Some(br#"{"enabled":true}"#.as_slice())
    );
    assert_eq!(
        requests[1].body.as_deref(),
        Some(b"a=1&a=2&b=x".as_slice())
    );
    assert_eq!(
        requests[2].body.as_deref(),
        Some(b"hello".as_slice())
    );
}

#[tokio::test]
async fn invalid_script_error_objects_are_rejected() {
    let runner = super::runner();
    let script = script(
        "function main() { return { error: { code: 'bad code!' } }; }",
    );
    assert_eq!(
        runner
            .execute::<Value>(script, ExecuteContext::new(json!({})))
            .await
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::InvalidResult
    );
}
