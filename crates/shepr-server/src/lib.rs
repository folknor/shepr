pub(crate) mod app;
pub mod claude;
mod limits;
pub(crate) mod logging;
pub(crate) mod server;
mod ui;

pub use server::headless::{RunServerError, ServerReady, log_panics, run_server};

#[cfg(test)]
mod agent_integration_contract_tests;
#[cfg(test)]
mod agent_report_test_support;
#[cfg(test)]
mod test_support;
