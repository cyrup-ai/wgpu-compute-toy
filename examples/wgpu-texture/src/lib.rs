// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! wgpu-texture library providing GPU-accelerated texture rendering with dioxus signal integration
//! 
//! This library wraps wgpu-compute-toy functionality with ergonomic dioxus signal support
//! and minijinja template processing for dynamic shader parameters.
//! 
//! # Performance Constraints
//! - Zero allocation during update cycles
//! - Blazing-fast performance with pre-allocated buffers
//! - No unsafe code, no unchecked operations, no locking
//! - Elegant ergonomic API design
//! 
//! # Primary Demonstration
//! Uses bandwidth.wgsl as the primary and only demonstration shader

mod errors;
mod renderer;
mod signals;
mod templates;
mod texture_manager;
mod memory_pool;

pub use errors::{TextureError, TextureResult};
pub use renderer::WgpuTextureRenderer;
pub use signals::{SignalValue, SignalWatcher};
pub use templates::TemplateEngine;

// WgpuTextureRenderer implementation moved to renderer/mod.rs
// for multi-component architecture

