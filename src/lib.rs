//! Chunk pre-generation plugin for Pumpkin, modelled on the behaviour of Chunky.
//!
//! The shape, iterator, progress, model, config, limiter, confirm and help modules are pure and build on every target.
//! The command and plugin glue only exist for the wasm component build. Scheduler tests use
//! a host-only SDK boundary to exercise the production task module.

pub mod config;
pub mod confirm;
pub mod help;
pub mod iterator;
pub mod lang;
pub mod limiter;
pub mod model;
pub mod progress;
pub mod shape;
pub mod update;

#[cfg(target_family = "wasm")]
mod commands;
#[cfg(target_family = "wasm")]
mod display;
#[cfg(target_family = "wasm")]
mod http;
#[cfg(target_family = "wasm")]
mod plugin;
#[cfg(any(target_family = "wasm", test))]
#[cfg_attr(all(test, not(target_family = "wasm")), allow(dead_code))]
mod task;
#[cfg(target_family = "wasm")]
mod updater;

#[cfg(all(test, not(target_family = "wasm")))]
mod task_test_support;
