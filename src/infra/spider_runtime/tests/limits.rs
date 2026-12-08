//! 测试执行超时、取消、内存以及请求和响应资源预算。

use super::{MockTransport, config, policy, runner, script};
use crate::infra::spider_runtime::{
    ExecuteContext, RuntimeErrorKind, ScriptRunner,
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

#[tokio::test]
async fn infinite_javascript_loop_is_interrupted() {
    let mut config = config();
    config.default_limits.execution_timeout =
        Duration::from_millis(500);
    let runner = ScriptRunner::new(config).expect("runner");
    let script = script("function main() { while (true) {} }");
    let error = runner
        .execute::<serde_json::Value>(
            Arc::clone(&script),
            ExecuteContext::new(json!({})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Timeout);

    let healthy =
        super::script("function main() { return { result: 42 }; }");
    let output = runner
        .execute::<u32>(
            Arc::clone(&healthy),
            ExecuteContext::new(json!({})),
        )
        .await
        .expect("runner remains usable");
    assert_eq!(output, 42);
}

#[tokio::test]
async fn never_settling_promise_uses_overall_timeout() {
    let mut config = config();
    config.default_limits.execution_timeout =
        Duration::from_millis(80);
    let runner = ScriptRunner::new(config).expect("runner");
    let script = super::script(
        "async function main() { await new Promise(() => {}); }",
    );
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        runner.execute::<serde_json::Value>(
            Arc::clone(&script),
            ExecuteContext::new(json!({})),
        ),
    )
    .await
    .expect("worker enforces its own deadline")
    .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Timeout);
}

#[tokio::test]
async fn arguments_over_the_limit_are_rejected_before_queueing() {
    let runner = runner();
    let mut limits = config().default_limits;
    limits.max_args_bytes = 8;
    let script =
        super::script("function main() { return { result: 1 }; }");
    let error = runner
        .execute::<u32>(
            Arc::clone(&script),
            ExecuteContext::new(json!({ "value": "too large" }))
                .with_policy(
                crate::infra::spider_runtime::ExecutionPolicy::new()
                    .with_limits(limits),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimit);
}

#[tokio::test]
async fn dropping_execute_cancels_the_worker_side_execution() {
    use crate::infra::spider_runtime::Script;

    let runner =
        Arc::new(ScriptRunner::new(config()).expect("runner"));
    let pending = Arc::new(
        Script::new(
            "test.pending",
            1,
            1,
            "async function main() { await new Promise(() => {}); }",
        )
        .expect("pending script"),
    );
    let task_runner = Arc::clone(&runner);
    let task_script = Arc::clone(&pending);
    let task = tokio::spawn(async move {
        task_runner
            .execute::<u32>(
                task_script,
                ExecuteContext::new(json!({})),
            )
            .await
    });
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    task.abort();
    let _ = task.await;

    let healthy =
        super::script("function main() { return { result: 42 }; }");
    let output = tokio::time::timeout(
        Duration::from_secs(1),
        runner.execute::<u32>(
            Arc::clone(&healthy),
            ExecuteContext::new(json!({})),
        ),
    )
    .await
    .expect("cancelled task releases its execution capacity")
    .expect("runner remains usable");
    assert_eq!(output, 42);
}

#[tokio::test]
async fn quickjs_memory_limit_is_enforced() {
    let mut config = config();
    config.default_limits.max_script_memory_bytes = 2 * 1024 * 1024;
    config.default_limits.execution_timeout = Duration::from_secs(1);
    let runner = ScriptRunner::new(config).expect("runner");
    let script = super::script(
        r#"
        function main() {
            const values = [];
            while (true) {
                values.push("x".repeat(1024));
            }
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
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimit);
}

#[tokio::test]
async fn total_request_budget_exhaustion_is_not_plain_cancellation() {
    let transport = MockTransport::new();
    transport.push_text("first");
    let mut config = config();
    config.default_limits.max_requests = 1;
    let runner =
        ScriptRunner::with_transport(config, transport.clone())
            .expect("runner");
    let script = super::script(
        r#"
        async function main() {
            await spider.request({ url: "https://example.com/1" });
            try {
                await spider.request({ url: "https://example.com/2" });
            } catch {
                // 终止性预算错误即使被 catch，也不能转化为成功结果。
                return { result: true };
            }
            return { result: false };
        }
        "#,
    );
    let error = runner
        .execute::<bool>(
            Arc::clone(&script),
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimit);
}

#[tokio::test]
async fn response_body_budget_is_enforced() {
    let transport = MockTransport::new();
    transport.push_text("abc");
    let mut config = config();
    config.default_limits.max_response_body_bytes = 2;
    let runner =
        ScriptRunner::with_transport(config, transport.clone())
            .expect("runner");
    let script = super::script(
        r#"
        async function main() {
            await spider.request({ url: "https://example.com/1" });
            return { result: true };
        }
        "#,
    );
    let error = runner
        .execute::<bool>(
            Arc::clone(&script),
            ExecuteContext::new(json!({})).with_policy(policy()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Network);
}
