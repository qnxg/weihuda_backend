//! 安装脚本可用的宿主能力，并提供 JS 侧请求封装、结果规范化和宿主错误识别。

use super::session::ExecutionSession;
use rquickjs::{Ctx, Function, prelude::Async};
use std::sync::Arc;

pub(crate) mod http;

/// Rust 在加载用户源码前取得的内部函数。
/// 对应全局入口随后被删除，避免脚本替换验证逻辑。
pub(crate) struct HostFunctions<'js> {
    pub normalize: Function<'js>,
    pub is_host_error: Function<'js>,
}

/// 注册脚本唯一拥有的网络能力。原始函数只交换 JSON 字符串，
/// 不向 JS 暴露 reqwest、HeaderMap 或 ExecutionSession。
pub(crate) fn install<'js>(
    ctx: &Ctx<'js>,
    session: Arc<ExecutionSession>,
) -> rquickjs::Result<HostFunctions<'js>> {
    let function = Function::new(
        ctx.clone(),
        Async(move |input: String| {
            let session = Arc::clone(&session);
            // Async 闭包在 host function 被调用时执行；预算登记
            // 不能延迟到返回的 Future 第一次被 poll。
            let request_guard = session.begin_request();
            async move {
                http::execute_raw(session, input, request_guard).await
            }
        }),
    )?;
    ctx.globals().set("__spider_request", function)?;
    ctx.eval::<(), _>(HOST_PRELUDE)?;

    let normalize = ctx.globals().get("__spider_normalize")?;
    let is_host_error =
        ctx.globals().get("__spider_is_host_error")?;
    ctx.globals().remove("__spider_normalize")?;
    ctx.globals().remove("__spider_is_host_error")?;
    ctx.globals().remove("__spider_request")?;
    Ok(HostFunctions {
        normalize,
        is_host_error,
    })
}

const HOST_PRELUDE: &str = r#"
"use strict";

(function () {
    // 只有真正的宿主错误会进入这个私有 WeakSet。验证函数会在
    // 加载用户源码前交给 Rust，并从全局对象删除。
    const hostErrors = new WeakSet();
    const rawRequest = globalThis.__spider_request;

    function hostError(kind, code) {
        const error = { name: "SpiderHostError", kind, code };
        hostErrors.add(error);
        return error;
    }

    globalThis.__spider_is_host_error = function (value) {
        return (
            value !== null &&
            typeof value === "object" &&
            hostErrors.has(value)
        );
    };

    globalThis.spider = Object.freeze({
        request(spec) {
            let encoded;
            try {
                encoded = JSON.stringify(spec);
            } catch {
                return Promise.reject(hostError(
                    "invalid_request",
                    "invalid_request_spec",
                ));
            }
            if (encoded === undefined) {
                return Promise.reject(hostError(
                    "invalid_request",
                    "invalid_request_spec",
                ));
            }

            let pending;
            try {
                pending = rawRequest(encoded);
            } catch {
                return Promise.reject(hostError(
                    "invalid_request",
                    "invalid_request_spec",
                ));
            }
            return pending.then(
                (raw) => {
                    const output = JSON.parse(raw);
                    if (output.error) {
                        throw hostError(
                            output.error.kind,
                            output.error.code,
                        );
                    }
                    return output.response;
                },
                () => {
                    throw hostError(
                        "invalid_request",
                        "invalid_request_spec",
                    );
                },
            );
        },
    });
})();

globalThis.__spider_normalize = function (output) {
    const seen = new Set();

    function normalize(value) {
        if (value === null) {
            return null;
        }
        const kind = typeof value;
        if (kind === "string" || kind === "boolean") {
            return value;
        }
        if (kind === "number") {
            if (!Number.isFinite(value)) {
                throw new Error();
            }
            return value;
        }
        if (kind !== "object") {
            throw new Error();
        }
        if (seen.has(value)) {
            throw new Error();
        }
        seen.add(value);

        if (Array.isArray(value)) {
            const keys = Object.keys(value);
            if (keys.length !== value.length) {
                throw new Error();
            }
            const result = [];
            for (let index = 0; index < value.length; index += 1) {
                if (keys[index] !== String(index)) {
                    throw new Error();
                }
                result.push(normalize(value[index]));
            }
            seen.delete(value);
            return result;
        }

        const prototype = Object.getPrototypeOf(value);
        if (
            prototype !== Object.prototype &&
            prototype !== null
        ) {
            throw new Error();
        }
        if (
            Object.getOwnPropertySymbols(value).some((symbol) =>
                Object.prototype.propertyIsEnumerable.call(value, symbol))
        ) {
            throw new Error();
        }
        const result = Object.create(null);
        for (const key of Object.keys(value)) {
            result[key] = normalize(value[key]);
        }
        seen.delete(value);
        return result;
    }

    return JSON.stringify(normalize(output));
};
"#;
