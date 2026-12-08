//! 异步 JavaScript 爬虫运行时

mod config;
mod error;
mod executor;
mod host;
mod policy;
mod runner;
mod script;
mod session;

pub use config::RuntimeConfig;
pub use error::{RuntimeError, RuntimeErrorKind};
#[cfg_attr(
    not(test),
    expect(unused_imports, reason = "runtime 尚未接入业务")
)]
pub use policy::Origin;
pub use policy::{ExecutionLimits, ExecutionPolicy};
pub use runner::ExecuteContext;
#[cfg_attr(
    not(test),
    expect(unused_imports, reason = "runtime 尚未接入业务")
)]
pub use runner::ScriptRunner;
#[cfg_attr(
    not(test),
    expect(unused_imports, reason = "runtime 尚未接入业务")
)]
pub use script::SCRIPT_PROTOCOL_VERSION;
pub use script::Script;

#[cfg(test)]
mod tests;
