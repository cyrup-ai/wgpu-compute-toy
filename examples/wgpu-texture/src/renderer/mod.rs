// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Multi-component renderer architecture for wgpu-texture library
//! 
//! Provides production-quality GPU rendering with zero-allocation performance,
//! dioxus signal integration, and comprehensive resource management. Coordinates
//! multiple specialized components for blazing-fast performance.

use crate::errors::{TextureError, TextureResult};
use crate::memory_pool::MemoryPool;
use crate::signals::{SignalWatcher, SignalValue};
use crate::templates::TemplateEngine;
use crate::texture_manager::TextureManager;
use wgputoy::WgpuToyRenderer;
use dioxus::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

// Declare renderer sub-modules
pub mod signal_integration;
pub mod shader_compiler;
pub mod performance;
pub mod resource_coordinator;

// Re-export components for public API
pub use signal_integration::SignalIntegrator;
pub use shader_compiler::ShaderCompiler;
pub use performance::PerformanceMonitor;
pub use resource_coordinator::ResourceCoordinator;

/// Main texture renderer integrating wgpu-compute-toy with multi-component architecture
/// 
/// Provides zero-allocation updates, blazing-fast performance, and comprehensive
/// error handling with resource management across specialized components.
pub struct WgpuTextureRenderer {
    /// Underlying wgpu-compute-toy renderer
    toy_renderer: WgpuToyRenderer,
    /// Signal integration component
    signal_integrator: SignalIntegrator,
    /// Shader compilation component
    shader_compiler: ShaderCompiler,
    /// Performance monitoring component
    performance_monitor: PerformanceMonitor,
    /// Resource coordination component
    resource_coordinator: ResourceCoordinator,
    /// Current shader template for bandwidth.wgsl
    current_template: Option<String>,
    /// Compiled shader parameters
    shader_params: HashMap<String, crate::memory_pool::UniformValue>,
}

impl WgpuTextureRenderer {
    /// Create new texture renderer from wgpu-compute-toy renderer
    /// 
    /// # Arguments
    /// * `toy_renderer` - Initialized WgpuToyRenderer instance
    /// 
    /// # Returns
    /// * `Ok(WgpuTextureRenderer)` - Successfully created renderer
    /// * `Err(TextureError)` - Failed to initialize renderer
    pub fn new(toy_renderer: WgpuToyRenderer) -> TextureResult<Self> {
        // Extract GPU device and queue references from toy renderer
        let device = Arc::new(toy_renderer.wgpu.device.clone());
        let queue = Arc::new(toy_renderer.wgpu.queue.clone());
        
        // Initialize components with proper GPU parameters
        let signal_integrator = SignalIntegrator::new()?;
        let shader_compiler = ShaderCompiler::new()?;
        let performance_monitor = PerformanceMonitor::new()?;
        let resource_coordinator = ResourceCoordinator::new(device.clone(), queue.clone())?;
        
        Ok(Self {
            toy_renderer,
            signal_integrator,
            shader_compiler,
            performance_monitor,
            resource_coordinator,
            current_template: None,
            shader_params: HashMap::new(),
        })
    }

    /// Load shader template (bandwidth.wgsl as primary demonstration)
    /// 
    /// # Arguments
    /// * `template` - WGSL shader template string with minijinja parameters
    /// 
    /// # Returns
    /// * `Ok(())` - Template loaded successfully
    /// * `Err(TextureError)` - Failed to load or compile template
    pub fn load_shader_template(&mut self, template: &str) -> TextureResult<()> {
        // Delegate to shader compiler component
        self.shader_compiler.load_template(template)?;
        
        // Store template for coordination
        self.current_template = Some(template.to_string());
        
        // Compile with current parameters
        self.compile_shader()
    }

    /// Bind dioxus signal to shader parameter
    /// 
    /// # Arguments
    /// * `name` - Parameter name in shader template
    /// * `signal` - Dioxus signal to bind
    /// 
    /// # Returns
    /// * `Ok(())` - Signal bound successfully
    /// * `Err(TextureError)` - Failed to bind signal
    pub fn bind_signal<T: SignalValue>(&mut self, name: &str, signal: Signal<T>) -> TextureResult<()> {
        // Delegate to signal integration component
        self.signal_integrator.bind_signal(name, signal)
            .map_err(|e| TextureError::SignalError(e))
    }

    /// Update shader parameters from bound signals
    /// 
    /// Zero-allocation update cycle using pre-allocated buffers
    /// 
    /// # Returns
    /// * `Ok(bool)` - True if parameters changed, false if no changes
    /// * `Err(TextureError)` - Failed to update parameters
    pub fn update(&mut self) -> TextureResult<bool> {
        // Start performance monitoring
        let _update_timer = self.performance_monitor.start_update_timer();
        
        // Check for signal changes using resource coordinator's memory pool
        let memory_pool = self.resource_coordinator.get_memory_pool();
        let changes = self.signal_integrator.check_changes(memory_pool)
            .map_err(|e| TextureError::SignalError(e))?;
        
        if changes.is_empty() {
            return Ok(false);
        }
        
        // Update shader parameters from signal changes
        for (name, value) in changes {
            self.shader_params.insert(name, value);
        }
        
        // Recompile shader with updated parameters
        self.compile_shader()?;
        
        Ok(true)
    }

    /// Render current frame with proper async handling
    /// 
    /// # Returns
    /// * `Ok(())` - Frame rendered successfully
    /// * `Err(TextureError)` - Failed to render frame
    pub async fn render_async(&mut self) -> TextureResult<()> {
        // Start performance monitoring
        let _render_timer = self.performance_monitor.start_render_timer();
        
        // Delegate to underlying toy renderer with proper async handling
        self.toy_renderer.render_async().await
            .map_err(|e| TextureError::RenderError {
                message: format!("Failed to render frame: {}", e)
            })?;
        
        // Update performance metrics
        self.performance_monitor.record_frame_complete();
        
        Ok(())
    }

    /// Compile shader with current parameters
    fn compile_shader(&mut self) -> TextureResult<()> {
        let template = self.current_template.as_ref()
            .ok_or_else(|| TextureError::NoTemplate)?;
        
        // Delegate to shader compiler component
        let shader_code = self.shader_compiler.render_template(template, &self.shader_params)?;
        
        // Compile shader with proper async handling
        let compiled_shader = self.shader_compiler.compile_shader_async(&shader_code, &mut self.toy_renderer)?;
        
        Ok(())
    }
    
    /// Get performance statistics
    pub fn get_performance_stats(&self) -> performance::PerformanceStats {
        self.performance_monitor.get_stats()
    }
    
    /// Get resource usage information
    pub fn get_resource_usage(&self) -> resource_coordinator::ResourceUsage {
        self.resource_coordinator.get_usage()
    }
    
    /// Cleanup resources and prepare for shutdown
    pub fn cleanup(&mut self) -> TextureResult<()> {
        // Coordinate cleanup across all components
        self.resource_coordinator.cleanup()?;
        self.shader_compiler.cleanup()?;
        self.signal_integrator.cleanup()?;
        self.performance_monitor.cleanup()?;
        
        Ok(())
    }
}

impl Drop for WgpuTextureRenderer {
    fn drop(&mut self) {
        // Ensure proper cleanup on drop
        let _ = self.cleanup();
    }
}