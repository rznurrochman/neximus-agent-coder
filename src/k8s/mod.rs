//! The Kubernetes menu: kubectl and helm against a context of a kubeconfig (the cluster browser, YAML, logs, shells,
//! port-forwards, metrics, Helm). Declared from src/views/k8s.rs.
pub mod browser;
pub mod bulk;
pub mod cli;
mod forward;
mod helm;
mod logs;
pub mod menu;
pub mod model;
mod shell;
pub mod state;
mod yaml;
#[cfg(test)]
mod tests;
