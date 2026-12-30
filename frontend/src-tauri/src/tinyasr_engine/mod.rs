//! TinyASR: compact INT4 multilingual speech recognition that runs on the CPU.
//!
//! - `catalog`: language packs and shared assets, pinned to one Hugging Face revision
//! - `engine`: downloads, model lifecycle and inference
//! - `commands`: Tauri command interface for the frontend

pub mod catalog;
pub mod commands;
pub mod engine;

pub use engine::{TinyAsrEngine, TinyAsrModelInfo, TinyAsrModelStatus};
