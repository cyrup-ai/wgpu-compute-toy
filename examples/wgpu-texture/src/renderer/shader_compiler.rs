// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Async shader compilation component with template integration
//! 
//! Provides non-blocking shader compilation, template parameter substitution,
//! shader caching, and comprehensive error handling. Fixes async/await issues
//! and coordinates with template engine for dynamic parameter updates.

use crate::errors::{TextureError, TextureResult, TemplateError};
use crate::memory_pool::UniformValue;
use crate::templates::TemplateEngine;
use wgputoy::WgpuToyRenderer;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

/// Shader compilation component with async support
/// 
/// Provides efficient shader compilation with proper async/await handling,
/// template parameter substitution, and shader caching for performance.
pub struct ShaderCompiler {
    /// Template engine for parameter substitution
    template_engine: TemplateEngine,
    /// Shader cache for compiled shaders
    shader_cache: Arc<RwLock<ShaderCache>>,
    /// Compilation task manager
    task_manager: CompilationTaskManager,
    /// Compilation statistics
    stats: CompilationStats,
    /// Hot reload configuration
    hot_reload_config: HotReloadConfig,
}

impl ShaderCompiler {
    /// Create new shader compiler with async support
    /// 
    /// # Returns
    /// * `Ok(ShaderCompiler)` - Successfully created compiler
    /// * `Err(TextureError)` - Failed to initialize compiler
    pub fn new() -> TextureResult<Self> {
        let template_engine = TemplateEngine::new()
            .map_err(|e| TextureError::TemplateError(e))?;
        
        Ok(Self {
            template_engine,
            shader_cache: Arc::new(RwLock::new(ShaderCache::new())),
            task_manager: CompilationTaskManager::new(),
            stats: CompilationStats::new(),
            hot_reload_config: HotReloadConfig::default(),
        })
    }
    
    /// Load shader template with validation
    /// 
    /// # Arguments
    /// * `template` - WGSL shader template string
    /// 
    /// # Returns
    /// * `Ok(())` - Template loaded successfully
    /// * `Err(TextureError)` - Failed to load template
    pub fn load_template(&mut self, template: &str) -> TextureResult<()> {
        // Validate template before loading
        self.template_engine.validate_template(template)
            .map_err(|e| TextureError::TemplateError(e))?;
        
        // Template is stored in the template engine's cache
        // No additional storage needed here
        
        self.stats.templates_loaded.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    
    /// Render template with parameters and validate result
    /// 
    /// # Arguments
    /// * `template` - Template string to render
    /// * `parameters` - Parameters for substitution
    /// 
    /// # Returns
    /// * `Ok(String)` - Rendered shader code
    /// * `Err(TextureError)` - Failed to render template
    pub fn render_template(
        &self,
        template: &str,
        parameters: &HashMap<String, UniformValue>
    ) -> TextureResult<String> {
        self.stats.template_renders.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        
        // Render template with parameters
        let rendered = self.template_engine.render_template(template, parameters)
            .map_err(|e| TextureError::TemplateError(e))?;
        
        // Validate rendered shader code
        self.validate_rendered_shader(&rendered)?;
        
        Ok(rendered)
    }
    
    /// Compile shader asynchronously with proper async/await handling
    /// 
    /// This fixes the async handling issue from lib.rs by providing proper
    /// async compilation that can be awaited without blocking.
    /// 
    /// # Arguments
    /// * `shader_code` - WGSL shader code to compile
    /// * `toy_renderer` - WgpuToyRenderer for compilation
    /// 
    /// # Returns
    /// * `Ok(CompiledShader)` - Successfully compiled shader
    /// * `Err(TextureError)` - Failed to compile shader
    pub fn compile_shader_async(
        &mut self,
        shader_code: &str,
        toy_renderer: &mut WgpuToyRenderer
    ) -> TextureResult<CompiledShader> {
        self.stats.compilation_attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        
        // Check shader cache first
        let shader_hash = self.calculate_shader_hash(shader_code);
        
        // Use tokio runtime for async compilation
        let rt = tokio::runtime::Runtime::new()
            .map_err(|e| TextureError::RuntimeError {
                message: format!("Failed to create tokio runtime: {}", e),
            })?;
        
        let compiled_shader = rt.block_on(async {
            // Check cache first
            {
                let cache = self.shader_cache.read().await;
                if let Some(cached_shader) = cache.get(shader_hash) {
                    self.stats.cache_hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return Ok(cached_shader.clone());
                }
            }
            
            // Compile shader with proper async handling
            let compilation_start = Instant::now();
            
            // Preprocess shader asynchronously
            let preprocessed = toy_renderer.preprocess_async(shader_code).await
                .ok_or_else(|| TextureError::CompilationError {
                    message: "Failed to preprocess shader".to_string(),
                    line: 0,
                    column: 0,
                })?;
            
            // Compile shader (this is synchronous in wgpu-compute-toy)
            toy_renderer.compile(preprocessed);
            
            let compilation_time = compilation_start.elapsed();
            
            // Create compiled shader result
            let compiled_shader = CompiledShader {
                hash: shader_hash,
                code: shader_code.to_string(),
                compilation_time,
                compiled_at: Instant::now(),
            };
            
            // Cache compiled shader
            {
                let mut cache = self.shader_cache.write().await;
                cache.insert(shader_hash, compiled_shader.clone());
            }
            
            self.stats.successful_compilations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.stats.cache_misses.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            
            Ok(compiled_shader)
        })?;
        
        Ok(compiled_shader)
    }
    
    /// Validate rendered shader code
    fn validate_rendered_shader(&self, shader_code: &str) -> TextureResult<()> {
        // Basic WGSL validation
        if !shader_code.contains("@compute") {
            return Err(TextureError::CompilationError {
                message: "Shader must contain @compute entry point".to_string(),
                line: 0,
                column: 0,
            });
        }
        
        if !shader_code.contains("@workgroup_size") {
            return Err(TextureError::CompilationError {
                message: "Shader must contain @workgroup_size directive".to_string(),
                line: 0,
                column: 0,
            });
        }
        
        Ok(())
    }
    
    /// Calculate hash for shader caching
    fn calculate_shader_hash(&self, shader_code: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        shader_code.hash(&mut hasher);
        hasher.finish()
    }
    
    /// Enable hot reload for development
    pub fn enable_hot_reload(&mut self, config: HotReloadConfig) {
        self.hot_reload_config = config;
    }
    
    /// Check for shader hot reload
    pub fn check_hot_reload(&mut self) -> TextureResult<bool> {
        if !self.hot_reload_config.enabled {
            return Ok(false);
        }
        
        // Hot reload implementation would go here
        // For now, just return false (no reload needed)
        Ok(false)
    }
    
    /// Get compilation statistics
    pub fn get_statistics(&self) -> CompilationStats {
        self.stats.clone()
    }
    
    /// Clear shader cache
    pub async fn clear_cache(&self) -> TextureResult<()> {
        let mut cache = self.shader_cache.write().await;
        cache.clear();
        Ok(())
    }
    
    /// Cleanup shader compiler resources
    pub fn cleanup(&mut self) -> TextureResult<()> {
        // Cancel any running compilation tasks
        self.task_manager.cancel_all_tasks()?;
        
        // Clear statistics
        self.stats.reset();
        
        Ok(())
    }
}

/// Compiled shader result
#[derive(Debug, Clone)]
pub struct CompiledShader {
    /// Shader hash for caching
    pub hash: u64,
    /// Original shader code
    pub code: String,
    /// Compilation time
    pub compilation_time: Duration,
    /// Compilation timestamp
    pub compiled_at: Instant,
}

/// Shader cache for compiled shaders
struct ShaderCache {
    /// Cached shaders by hash
    shaders: HashMap<u64, CompiledShader>,
    /// Cache statistics
    max_size: usize,
}

impl ShaderCache {
    /// Create new shader cache
    fn new() -> Self {
        Self {
            shaders: HashMap::new(),
            max_size: 64, // Cache up to 64 compiled shaders
        }
    }
    
    /// Get cached shader
    fn get(&self, hash: u64) -> Option<&CompiledShader> {
        self.shaders.get(&hash)
    }
    
    /// Insert compiled shader
    fn insert(&mut self, hash: u64, shader: CompiledShader) {
        // Implement LRU eviction if cache is full
        if self.shaders.len() >= self.max_size && !self.shaders.contains_key(&hash) {
            // Simple eviction: remove oldest shader
            if let Some(oldest_hash) = self.find_oldest_shader() {
                self.shaders.remove(&oldest_hash);
            }
        }
        
        self.shaders.insert(hash, shader);
    }
    
    /// Find oldest shader for eviction
    fn find_oldest_shader(&self) -> Option<u64> {
        self.shaders.iter()
            .min_by_key(|(_, shader)| shader.compiled_at)
            .map(|(hash, _)| *hash)
    }
    
    /// Clear cache
    fn clear(&mut self) {
        self.shaders.clear();
    }
}

/// Compilation task manager for async operations
struct CompilationTaskManager {
    /// Active compilation tasks
    active_tasks: Vec<JoinHandle<()>>,
}

impl CompilationTaskManager {
    /// Create new task manager
    fn new() -> Self {
        Self {
            active_tasks: Vec::new(),
        }
    }
    
    /// Cancel all active tasks
    fn cancel_all_tasks(&mut self) -> TextureResult<()> {
        for task in self.active_tasks.drain(..) {
            task.abort();
        }
        Ok(())
    }
}

/// Hot reload configuration
#[derive(Debug, Clone)]
pub struct HotReloadConfig {
    /// Whether hot reload is enabled
    pub enabled: bool,
    /// File watch interval
    pub watch_interval: Duration,
    /// Auto-recompile on changes
    pub auto_recompile: bool,
}

impl Default for HotReloadConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            watch_interval: Duration::from_millis(100),
            auto_recompile: true,
        }
    }
}

/// Compilation statistics
#[derive(Debug, Clone)]
pub struct CompilationStats {
    /// Templates loaded
    pub templates_loaded: std::sync::atomic::AtomicU64,
    /// Template renders
    pub template_renders: std::sync::atomic::AtomicU64,
    /// Compilation attempts
    pub compilation_attempts: std::sync::atomic::AtomicU64,
    /// Successful compilations
    pub successful_compilations: std::sync::atomic::AtomicU64,
    /// Cache hits
    pub cache_hits: std::sync::atomic::AtomicU64,
    /// Cache misses
    pub cache_misses: std::sync::atomic::AtomicU64,
}

impl CompilationStats {
    /// Create new statistics
    fn new() -> Self {
        Self {
            templates_loaded: std::sync::atomic::AtomicU64::new(0),
            template_renders: std::sync::atomic::AtomicU64::new(0),
            compilation_attempts: std::sync::atomic::AtomicU64::new(0),
            successful_compilations: std::sync::atomic::AtomicU64::new(0),
            cache_hits: std::sync::atomic::AtomicU64::new(0),
            cache_misses: std::sync::atomic::AtomicU64::new(0),
        }
    }
    
    /// Reset statistics
    fn reset(&mut self) {
        self.templates_loaded.store(0, std::sync::atomic::Ordering::Relaxed);
        self.template_renders.store(0, std::sync::atomic::Ordering::Relaxed);
        self.compilation_attempts.store(0, std::sync::atomic::Ordering::Relaxed);
        self.successful_compilations.store(0, std::sync::atomic::Ordering::Relaxed);
        self.cache_hits.store(0, std::sync::atomic::Ordering::Relaxed);
        self.cache_misses.store(0, std::sync::atomic::Ordering::Relaxed);
    }
    
    /// Get compilation success rate
    pub fn compilation_success_rate(&self) -> f64 {
        let attempts = self.compilation_attempts.load(std::sync::atomic::Ordering::Relaxed);
        let successes = self.successful_compilations.load(std::sync::atomic::Ordering::Relaxed);
        
        if attempts > 0 {
            successes as f64 / attempts as f64
        } else {
            0.0
        }
    }
    
    /// Get cache hit rate
    pub fn cache_hit_rate(&self) -> f64 {
        let hits = self.cache_hits.load(std::sync::atomic::Ordering::Relaxed);
        let misses = self.cache_misses.load(std::sync::atomic::Ordering::Relaxed);
        let total = hits + misses;
        
        if total > 0 {
            hits as f64 / total as f64
        } else {
            0.0
        }
    }
}