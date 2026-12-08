//! 测试 Promise 语义、宿主错误识别以及执行 Future 的 Send 与清理行为。

use super::{runner, script};
use crate::infra::spider_runtime::{
    ExecuteContext, RuntimeErrorKind,
};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn async_main_preserves_locals_across_await() {
    let runner = runner();
    let script = script(
        r#"
        async function main({ args }) {
            const first = args.value;
            await Promise.resolve();
            const second = first + 1;
            await Promise.resolve(second);
            return { result: second };
        }
        "#,
    );
    let output = runner
        .execute::<u32>(
            Arc::clone(&script),
            ExecuteContext::new(json!({ "value": 41 })),
        )
        .await
        .expect("async result");
    assert_eq!(output, 42);
}

#[tokio::test]
async fn rejected_script_promise_is_a_script_exception() {
    let runner = runner();
    let script = script(
        r#"
        async function main() {
            await Promise.resolve();
            throw new Error("private script exception");
        }
        "#,
    );
    let error = runner
        .execute::<serde_json::Value>(
            Arc::clone(&script),
            ExecuteContext::new(json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptException);
    assert!(!error.to_string().contains("private script exception"));
}

#[tokio::test]
async fn script_cannot_forge_a_host_error_by_its_json_shape() {
    let runner = runner();
    let script = script(
        r#"
        async function main() {
            await Promise.resolve();
            throw {
                name: "SpiderHostError",
                kind: "network",
                code: "connect_failed",
            };
        }
        "#,
    );
    let error = runner
        .execute::<serde_json::Value>(
            Arc::clone(&script),
            ExecuteContext::new(json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptException);
}

#[tokio::test]
async fn public_execute_future_is_send() {
    let runner = runner();
    let script = script("function main() { return { result: 1 }; }");
    let future = runner.execute::<u32>(
        Arc::clone(&script),
        ExecuteContext::new(json!({})),
    );
    fn assert_send<T: Send>(_: &T) {}
    assert_send(&future);
}

#[tokio::test]
async fn successful_completion_does_not_race_with_session_cleanup() {
    let runner = runner();
    let script = script(
        "async function main() { await Promise.resolve(); return { result: 42 }; }",
    );
    for _ in 0..100 {
        let output = runner
            .execute::<u32>(
                Arc::clone(&script),
                ExecuteContext::new(json!({})),
            )
            .await
            .expect("successful execution must not become cancelled");
        assert_eq!(output, 42);
    }
}
