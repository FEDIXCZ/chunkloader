//! Chunk pre-generation plugin for Pumpkin, modelled on the behaviour of Chunky.
//!
//! The shape, iterator, progress, model, config, limiter, confirm and help modules are pure and build on every target.
//! The command, task and plugin glue only exists for the wasm component build.

pub mod config;
pub mod confirm;
pub mod help;
pub mod iterator;
pub mod limiter;
pub mod model;
pub mod progress;
pub mod shape;

#[cfg(target_family = "wasm")]
mod commands;
#[cfg(target_family = "wasm")]
mod plugin;
#[cfg(target_family = "wasm")]
mod task;
