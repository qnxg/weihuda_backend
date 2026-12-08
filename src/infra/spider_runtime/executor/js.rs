//! 在 QuickJS 中加载并执行脚本

use super::super::{
    ExecutionLimits, RuntimeError, RuntimeErrorKind, host,
    script::Script, session::ExecutionSession,
};
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Ctx,
    Function, Value, promise::MaybePromise,
};
use serde_json::Value as JsonValue;
use std::{sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

#[tracing::instrument(
    skip_all,
    fields(script_id = %script.id(), script_version = %script.version())
)]
pub(super) async fn validate(
    script: Arc<Script>,
    limits: ExecutionLimits,
    deadline: Instant,
    cancellation: CancellationToken,
) -> Result<(), RuntimeError> {
    let runtime =
        create_runtime(limits, deadline, cancellation.clone())
            .await?;
    let context = AsyncContext::full(&runtime)
        .await
        .map_err(|_| RuntimeError::new(RuntimeErrorKind::Internal))?;
    let result = context
        .async_with(async |ctx| load_main(&ctx, &script).map(|_| ()))
        .await;
    result.map_err(|error| {
        execution_error(deadline, &cancellation, error)
    })
}

#[tracing::instrument(
    skip_all,
    fields(script_id = %script.id(), script_version = %script.version())
)]
pub(super) async fn execute(
    script: Arc<Script>,
    args: JsonValue,
    limits: ExecutionLimits,
    session: Arc<ExecutionSession>,
) -> Result<String, RuntimeError> {
    let runtime = create_runtime(
        limits,
        session.deadline,
        session.cancellation.clone(),
    )
    .await?;
    let context = AsyncContext::full(&runtime)
        .await
        .map_err(|_| RuntimeError::new(RuntimeErrorKind::Internal))?;
    let input = serde_json::to_string(
        &serde_json::json!({ "args": args }),
    )
    .map_err(|_| RuntimeError::new(RuntimeErrorKind::Internal))?;
    let output = context
        .async_with(async |ctx| {
            let host_functions =
                host::install(&ctx, Arc::clone(&session)).map_err(
                    |_| RuntimeError::new(RuntimeErrorKind::Internal),
                )?;
            let main = load_main(&ctx, &script).map_err(|error| {
                execution_error(
                    session.deadline,
                    &session.cancellation,
                    error,
                )
            })?;
            let input = ctx.json_parse(input).map_err(|_| {
                RuntimeError::new(RuntimeErrorKind::Internal)
            })?;
            let promise = main
                .call::<_, MaybePromise>((input,))
                .catch(&ctx)
                .map_err(|error| {
                    execution_error(
                        session.deadline,
                        &session.cancellation,
                        map_main_error(
                            &ctx,
                            error,
                            &host_functions.is_host_error,
                        ),
                    )
                })?;
            let output = promise
                .into_future::<Value>()
                .await
                .catch(&ctx)
                .map_err(|error| {
                    execution_error(
                        session.deadline,
                        &session.cancellation,
                        map_main_error(
                            &ctx,
                            error,
                            &host_functions.is_host_error,
                        ),
                    )
                })?;
            if session.has_active_requests() {
                return Err(RuntimeError::new(
                    RuntimeErrorKind::InvalidResult,
                ));
            }
            host_functions
                .normalize
                .call::<_, String>((output,))
                .map_err(|_| {
                    execution_error(
                        session.deadline,
                        &session.cancellation,
                        RuntimeError::new(
                            RuntimeErrorKind::InvalidResult,
                        ),
                    )
                })
        })
        .await?;
    let result = parse_main_output(&output);
    if let Some(error) = session.termination_error() {
        return Err(error);
    }
    if session.cancellation.is_cancelled() {
        return Err(RuntimeError::new(RuntimeErrorKind::Cancelled));
    }
    result
}

async fn create_runtime(
    limits: ExecutionLimits,
    deadline: Instant,
    cancellation: CancellationToken,
) -> Result<AsyncRuntime, RuntimeError> {
    let runtime = AsyncRuntime::new().map_err(|_| {
        RuntimeError::new(RuntimeErrorKind::ResourceLimit)
    })?;
    runtime
        .set_memory_limit(limits.max_script_memory_bytes)
        .await;
    runtime
        .set_max_stack_size(limits.max_script_stack_bytes)
        .await;
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            cancellation.is_cancelled() || Instant::now() >= deadline
        })))
        .await;
    Ok(runtime)
}

fn execution_error(
    deadline: Instant,
    cancellation: &CancellationToken,
    fallback: RuntimeError,
) -> RuntimeError {
    let is_terminal = matches!(
        fallback.kind(),
        RuntimeErrorKind::ResourceLimit
            | RuntimeErrorKind::Timeout
            | RuntimeErrorKind::Cancelled
            | RuntimeErrorKind::Internal
    );
    if cancellation.is_cancelled() && !is_terminal {
        RuntimeError::new(RuntimeErrorKind::Cancelled)
    } else if Instant::now() >= deadline && !is_terminal {
        RuntimeError::new(RuntimeErrorKind::Timeout)
    } else {
        fallback
    }
}

fn load_main<'js>(
    ctx: &Ctx<'js>,
    script: &Script,
) -> Result<Function<'js>, RuntimeError> {
    let source =
        format!("\"use strict\";\n{}\n;main", script.source());
    ctx.eval::<Function<'js>, _>(source).map_err(|_| {
        RuntimeError::new(RuntimeErrorKind::InvalidScript)
    })
}

fn map_main_error<'js>(
    ctx: &Ctx<'js>,
    error: CaughtError<'js>,
    is_host_error: &Function<'js>,
) -> RuntimeError {
    let value = match error {
        CaughtError::Exception(exception) => {
            if exception.message().is_some_and(|message| {
                matches!(
                    message.as_str(),
                    "out of memory" | "stack overflow"
                )
            }) {
                return RuntimeError::new(
                    RuntimeErrorKind::ResourceLimit,
                );
            }
            exception.into_object().into_value()
        }
        CaughtError::Value(value) => value,
        CaughtError::Error(rquickjs::Error::Allocation) => {
            return RuntimeError::new(
                RuntimeErrorKind::ResourceLimit,
            );
        }
        CaughtError::Error(_) => {
            return RuntimeError::new(
                RuntimeErrorKind::ScriptException,
            );
        }
    };
    let is_host_error = is_host_error
        .call::<_, bool>((value.clone(),))
        .unwrap_or(false);
    if !is_host_error {
        return RuntimeError::new(RuntimeErrorKind::ScriptException);
    }
    parse_host_rejection(ctx, value).unwrap_or_else(|| {
        RuntimeError::new(RuntimeErrorKind::ScriptException)
    })
}

fn parse_host_rejection<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
) -> Option<RuntimeError> {
    let output =
        ctx.json_stringify(value).ok().flatten()?.to_string().ok()?;
    let output: JsonValue = serde_json::from_str(&output).ok()?;
    let object = output.as_object()?;
    if object.get("name")?.as_str()? != "SpiderHostError" {
        return None;
    }
    let kind = object.get("kind")?.as_str()?;
    let code = object.get("code")?.as_str()?;
    let error_kind = match kind {
        "invalid_request" => RuntimeErrorKind::InvalidRequest,
        "network" => RuntimeErrorKind::Network,
        "policy" => RuntimeErrorKind::Policy,
        "runtime" => match code {
            "execution_timeout" => RuntimeErrorKind::Timeout,
            "execution_cancelled" => RuntimeErrorKind::Cancelled,
            "max_requests_exceeded" => {
                RuntimeErrorKind::ResourceLimit
            }
            _ => RuntimeErrorKind::Internal,
        },
        _ => return None,
    };
    Some(RuntimeError::new(error_kind))
}

fn parse_main_output(output: &str) -> Result<String, RuntimeError> {
    let output: JsonValue =
        serde_json::from_str(output).map_err(|_| {
            RuntimeError::new(RuntimeErrorKind::InvalidResult)
        })?;
    let object = output
        .as_object()
        .filter(|object| object.len() == 1)
        .ok_or_else(|| {
            RuntimeError::new(RuntimeErrorKind::InvalidResult)
        })?;
    if let Some(result) = object.get("result") {
        return serde_json::to_string(result).map_err(|_| {
            RuntimeError::new(RuntimeErrorKind::InvalidResult)
        });
    }
    let error = object
        .get("error")
        .and_then(JsonValue::as_object)
        .filter(|error| valid_script_error(error))
        .ok_or_else(|| {
            RuntimeError::new(RuntimeErrorKind::InvalidResult)
        })?;
    let _code = error.get("code").and_then(JsonValue::as_str);
    Err(RuntimeError::new(RuntimeErrorKind::ScriptFailure))
}

fn valid_script_error(
    error: &serde_json::Map<String, JsonValue>,
) -> bool {
    if !error.keys().all(|key| {
        matches!(
            key.as_str(),
            "code" | "path" | "expected" | "actual"
        )
    }) {
        return false;
    }
    let Some(code) = error.get("code").and_then(JsonValue::as_str)
    else {
        return false;
    };
    if code.is_empty()
        || code.len() > 64
        || !code.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'.' | b'_' | b'-')
        })
    {
        return false;
    }
    if let Some(path) = error.get("path").and_then(JsonValue::as_str)
    {
        if path.len() > 256
            || !path.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'.' | b'_' | b'-' | b'$' | b'[' | b']'
                    )
            })
        {
            return false;
        }
    } else if error.contains_key("path") {
        return false;
    }
    for key in ["expected", "actual"] {
        if let Some(kind) = error.get(key)
            && !kind.as_str().is_some_and(|kind| {
                matches!(
                    kind,
                    "null"
                        | "boolean"
                        | "number"
                        | "string"
                        | "array"
                        | "object"
                        | "bytes"
                        | "unknown"
                )
            })
        {
            return false;
        }
    }
    true
}
