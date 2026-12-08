//! 测试脚本元数据、源码校验、强类型结果和基础执行行为。

use super::{runner, script};
use crate::infra::spider_runtime::{
    ExecuteContext, RuntimeErrorKind, SCRIPT_PROTOCOL_VERSION, Script,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[test]
fn script_metadata_and_debug_are_safe() {
    let script =
        script("function main() { return { result: null }; }");
    assert_eq!(script.id(), "test.script");
    assert_eq!(script.version(), 1);
    assert_eq!(script.protocol_version(), SCRIPT_PROTOCOL_VERSION);

    let script = Script::new(
        "test.safe",
        1,
        1,
        "const privacySentinel = 'do-not-expose'; function main() {}",
    )
    .expect("valid script");
    let debug = format!("{script:?}");
    assert!(!debug.contains("do-not-expose"));
    assert!(debug.contains("test.safe"));

    assert!(
        Script::new("test.script", 1, 2, "function main() {}")
            .is_err()
    );
    assert!(Script::new("test.script", 1, 1, "  ").is_err());
}

#[test]
fn excessive_worker_configuration_is_rejected_before_thread_creation()
{
    let config = crate::infra::spider_runtime::RuntimeConfig {
        worker_count: usize::MAX,
        ..crate::infra::spider_runtime::RuntimeConfig::default()
    };
    let error =
        crate::infra::spider_runtime::ScriptRunner::new(config)
            .map(|_| ())
            .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Internal);
}

#[tokio::test]
async fn validate_checks_source_and_main() {
    let runner = runner();
    let valid =
        script("async function main() { return { result: 1 }; }");
    runner.validate(valid).await.expect("valid main");

    let missing = script("const value = 1;");
    assert_eq!(
        runner.validate(missing).await.unwrap_err().kind(),
        RuntimeErrorKind::InvalidScript
    );
    let not_function = script("const main = 1;");
    assert_eq!(
        runner.validate(not_function).await.unwrap_err().kind(),
        RuntimeErrorKind::InvalidScript
    );
}

#[derive(Debug, Deserialize, PartialEq)]
struct TypedOutput {
    message: String,
    count: u32,
}

#[tokio::test]
async fn execute_returns_typed_rust_result() {
    let runner = runner();
    let script = script(
        r#"
        function main({ args }) {
            return {
                result: {
                    message: args.prefix + " world",
                    count: 2,
                },
            };
        }
        "#,
    );
    let output = runner
        .execute::<TypedOutput>(
            Arc::clone(&script),
            ExecuteContext::new(json!({ "prefix": "hello" })),
        )
        .await
        .expect("typed output");
    assert_eq!(
        output,
        TypedOutput {
            message: "hello world".to_owned(),
            count: 2,
        }
    );
}

#[tokio::test]
async fn one_script_reference_can_be_shared_by_concurrent_executions()
{
    let runner = runner();
    let script = script(
        "function main({ args }) { return { result: args.value }; }",
    );
    let first = runner.execute::<u32>(
        Arc::clone(&script),
        ExecuteContext::new(json!({ "value": 1 })),
    );
    let second = runner.execute::<u32>(
        Arc::clone(&script),
        ExecuteContext::new(json!({ "value": 2 })),
    );
    let (first, second) = tokio::join!(first, second);
    assert_eq!(first.expect("first"), 1);
    assert_eq!(second.expect("second"), 2);
}

#[tokio::test]
async fn script_failure_and_type_mismatch_are_distinct() {
    let runner = runner();
    let failure = script(
        "function main() { return { error: { code: 'token_expired' } }; }",
    );
    assert_eq!(
        runner
            .execute::<serde_json::Value>(
                failure,
                ExecuteContext::new(json!({})),
            )
            .await
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ScriptFailure
    );

    let mismatch =
        script("function main() { return { result: 'text' }; }");
    assert_eq!(
        runner
            .execute::<u32>(mismatch, ExecuteContext::new(json!({})))
            .await
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ResultTypeMismatch
    );
}

#[tokio::test]
async fn non_json_results_are_rejected_without_silent_coercion() {
    let runner = runner();
    for expression in [
        "undefined",
        "Number.NaN",
        "Number.POSITIVE_INFINITY",
        "1n",
        "new Date()",
        "Promise.resolve(1)",
    ] {
        let source = format!(
            "function main() {{ return {{ result: {expression} }}; }}"
        );
        let script = script(&source);
        assert_eq!(
            runner
                .execute::<serde_json::Value>(
                    Arc::clone(&script),
                    ExecuteContext::new(json!({})),
                )
                .await
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::InvalidResult,
            "expression: {expression}"
        );
    }
}
