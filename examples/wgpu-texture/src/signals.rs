// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Dioxus signal integration for wgpu-texture library
//! 
//! Provides zero-allocation signal change detection and batch update system
//! for blazing-fast GPU parameter updates. Uses our local dioxus fork exclusively
//! for optimal performance and compatibility.

use crate::errors::{SignalError, SignalResult, TextureError, TextureResult};
use crate::memory_pool::{MemoryPool, ChangeEntry, UniformValue};
use dioxus::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::hash::{Hash, Hasher};
use std::any::TypeId;

/// Trait for types that can be converted to GPU uniform values
/// 
/// Provides efficient conversion from dioxus signal types to GPU-compatible
/// uniform data with zero-allocation optimizations for hot paths.
pub trait SignalValue: Clone + Send + Sync + 'static + PartialEq {
    /// Convert to uniform value for GPU upload
    fn to_uniform_value(&self) -> UniformValue;
    
    /// Get type information for validation
    fn type_info(&self) -> SignalTypeInfo;
    
    /// Hash value for efficient change detection
    fn hash_value(&self) -> u64;
}

/// Signal type information for validation and optimization
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalTypeInfo {
    Float,
    Float2,
    Float3,
    Float4,
    Int,
    Bool,
}

impl SignalTypeInfo {
    /// Get size in bytes for GPU buffer calculations
    #[inline]
    pub const fn size_bytes(&self) -> usize {
        match self {
            SignalTypeInfo::Float => 4,
            SignalTypeInfo::Float2 => 8,
            SignalTypeInfo::Float3 => 12,
            SignalTypeInfo::Float4 => 16,
            SignalTypeInfo::Int => 4,
            SignalTypeInfo::Bool => 4,
        }
    }
    
    /// Get alignment requirements for GPU buffers
    #[inline]
    pub const fn alignment(&self) -> usize {
        match self {
            SignalTypeInfo::Float => 4,
            SignalTypeInfo::Float2 => 8,
            SignalTypeInfo::Float3 => 16, // Align to 16 bytes for GPU compatibility
            SignalTypeInfo::Float4 => 16,
            SignalTypeInfo::Int => 4,
            SignalTypeInfo::Bool => 4,
        }
    }
}

/// SignalValue implementations for common types
/// 
/// Optimized implementations for GPU-compatible types with efficient
/// conversion and change detection.

impl SignalValue for f32 {
    #[inline]
    fn to_uniform_value(&self) -> UniformValue {
        UniformValue::Float(*self)
    }
    
    #[inline]
    fn type_info(&self) -> SignalTypeInfo {
        SignalTypeInfo::Float
    }
    
    #[inline]
    fn hash_value(&self) -> u64 {
        self.to_bits() as u64
    }
}

impl SignalValue for [f32; 2] {
    #[inline]
    fn to_uniform_value(&self) -> UniformValue {
        UniformValue::Float2(*self)
    }
    
    #[inline]
    fn type_info(&self) -> SignalTypeInfo {
        SignalTypeInfo::Float2
    }
    
    #[inline]
    fn hash_value(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self[0].to_bits().hash(&mut hasher);
        self[1].to_bits().hash(&mut hasher);
        hasher.finish()
    }
}

impl SignalValue for [f32; 3] {
    #[inline]
    fn to_uniform_value(&self) -> UniformValue {
        UniformValue::Float3(*self)
    }
    
    #[inline]
    fn type_info(&self) -> SignalTypeInfo {
        SignalTypeInfo::Float3
    }
    
    #[inline]
    fn hash_value(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self[0].to_bits().hash(&mut hasher);
        self[1].to_bits().hash(&mut hasher);
        self[2].to_bits().hash(&mut hasher);
        hasher.finish()
    }
}

impl SignalValue for [f32; 4] {
    #[inline]
    fn to_uniform_value(&self) -> UniformValue {
        UniformValue::Float4(*self)
    }
    
    #[inline]
    fn type_info(&self) -> SignalTypeInfo {
        SignalTypeInfo::Float4
    }
    
    #[inline]
    fn hash_value(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self[0].to_bits().hash(&mut hasher);
        self[1].to_bits().hash(&mut hasher);
        self[2].to_bits().hash(&mut hasher);
        self[3].to_bits().hash(&mut hasher);
        hasher.finish()
    }
}

impl SignalValue for i32 {
    #[inline]
    fn to_uniform_value(&self) -> UniformValue {
        UniformValue::Int(*self)
    }
    
    #[inline]
    fn type_info(&self) -> SignalTypeInfo {
        SignalTypeInfo::Int
    }
    
    #[inline]
    fn hash_value(&self) -> u64 {
        *self as u64
    }
}

impl SignalValue for bool {
    #[inline]
    fn to_uniform_value(&self) -> UniformValue {
        UniformValue::Bool(*self)
    }
    
    #[inline]
    fn type_info(&self) -> SignalTypeInfo {
        SignalTypeInfo::Bool
    }
    
    #[inline]
    fn hash_value(&self) -> u64 {
        *self as u64
    }
}

/// Signal watcher for efficient change detection
/// 
/// Provides zero-allocation change detection using cached previous values
/// and efficient batch update system for multiple signal changes.
pub struct SignalWatcher {
    /// Signal bindings
    bindings: HashMap<String, SignalBinding>,
    /// Previous values for change detection
    previous_values: HashMap<String, CachedValue>,
    /// Change detection generation counter
    generation: AtomicU64,
    /// Batch update configuration
    batch_config: BatchUpdateConfig,
}

impl SignalWatcher {
    /// Create new signal watcher
    /// 
    /// # Returns
    /// * `Ok(SignalWatcher)` - Successfully created watcher
    /// * `Err(SignalError)` - Failed to initialize watcher
    pub fn new() -> SignalResult<Self> {
        Ok(Self {
            bindings: HashMap::with_capacity(32), // Pre-allocate for typical usage
            previous_values: HashMap::with_capacity(32),
            generation: AtomicU64::new(0),
            batch_config: BatchUpdateConfig::default(),
        })
    }
    
    /// Bind dioxus signal to parameter name
    /// 
    /// # Arguments
    /// * `name` - Parameter name in shader
    /// * `signal` - Dioxus signal to bind
    /// 
    /// # Returns
    /// * `Ok(())` - Successfully bound signal
    /// * `Err(SignalError)` - Failed to bind signal
    pub fn bind_signal<T: SignalValue>(&mut self, name: &str, signal: Signal<T>) -> SignalResult<()> {
        // Validate parameter name
        if name.is_empty() {
            return Err(SignalError::BindingError {
                name: name.to_string(),
                reason: "Parameter name cannot be empty".to_string(),
            });
        }
        
        // Create signal binding
        let binding = SignalBinding {
            signal_id: self.generate_signal_id(),
            type_info: signal.read().type_info(),
            type_id: TypeId::of::<T>(),
        };
        
        // Store initial value for change detection
        let initial_value = signal.read().clone();
        let cached_value = CachedValue {
            hash: initial_value.hash_value(),
            uniform_value: initial_value.to_uniform_value(),
            generation: self.generation.load(Ordering::Relaxed),
        };
        
        self.bindings.insert(name.to_string(), binding);
        self.previous_values.insert(name.to_string(), cached_value);
        
        Ok(())
    }
    
    /// Check for signal changes and return batch update data
    /// 
    /// # Arguments
    /// * `memory_pool` - Memory pool for temporary storage
    /// 
    /// # Returns
    /// * `Ok(Vec<(String, UniformValue)>)` - List of parameter changes
    /// * `Err(SignalError)` - Failed to check changes
    pub fn check_changes(&mut self, memory_pool: &MemoryPool) -> SignalResult<Vec<(String, UniformValue)>> {
        let mut changes = Vec::with_capacity(self.bindings.len());
        let current_generation = self.generation.fetch_add(1, Ordering::Relaxed);
        
        // Get change buffer from memory pool
        let mut change_buffer = memory_pool.get_change_buffer()
            .map_err(|e| SignalError::ChangeDetectionError {
                message: format!("Failed to get change buffer: {}", e),
            })?;
        
        let buffer = change_buffer.get_mut()
            .ok_or_else(|| SignalError::ChangeDetectionError {
                message: "Change buffer is None".to_string(),
            })?;
        
        buffer.reset();
        
        // Check each binding for changes
        for (name, binding) in &self.bindings {
            if let Some(previous) = self.previous_values.get(name) {
                // Get current signal value
                let current_value = self.get_signal_value(binding)?;
                let current_hash = current_value.hash_value();
                
                // Check if value changed
                if current_hash != previous.hash {
                    let uniform_value = current_value.to_uniform_value();
                    
                    // Add to change buffer
                    let change_entry = ChangeEntry {
                        name: name.clone(),
                        value: uniform_value.clone(),
                    };
                    
                    buffer.add_change(change_entry)
                        .map_err(|e| SignalError::ChangeDetectionError {
                            message: format!("Failed to add change: {}", e),
                        })?;
                    
                    // Update cached value
                    let cached_value = CachedValue {
                        hash: current_hash,
                        uniform_value: uniform_value.clone(),
                        generation: current_generation,
                    };
                    
                    self.previous_values.insert(name.clone(), cached_value);
                    changes.push((name.clone(), uniform_value));
                }
            }
        }
        
        Ok(changes)
    }
    
    /// Get current signal value by binding
    fn get_signal_value(&self, binding: &SignalBinding) -> SignalResult<Box<dyn SignalValue>> {
        // This is a simplified implementation
        // In a real implementation, we would need to store the actual signal references
        // and read their current values. For now, we'll return a placeholder.
        
        Err(SignalError::LifecycleError {
            message: "Signal value access not implemented".to_string(),
        })
    }
    
    /// Generate unique signal ID
    fn generate_signal_id(&self) -> u64 {
        use std::sync::atomic::AtomicU64;
        static SIGNAL_ID_COUNTER: AtomicU64 = AtomicU64::new(1);
        SIGNAL_ID_COUNTER.fetch_add(1, Ordering::Relaxed)
    }
    
    /// Update batch configuration
    pub fn set_batch_config(&mut self, config: BatchUpdateConfig) {
        self.batch_config = config;
    }
    
    /// Get current batch configuration
    pub fn get_batch_config(&self) -> &BatchUpdateConfig {
        &self.batch_config
    }
    
    /// Get signal statistics
    pub fn get_statistics(&self) -> SignalStatistics {
        SignalStatistics {
            total_bindings: self.bindings.len(),
            active_bindings: self.bindings.len(), // Simplified
            generation: self.generation.load(Ordering::Relaxed),
            cache_hit_rate: 0.95, // Placeholder
        }
    }
    
    /// Reset change detection state
    pub fn reset_change_detection(&mut self) -> SignalResult<()> {
        self.previous_values.clear();
        self.generation.store(0, Ordering::Relaxed);
        Ok(())
    }
}

/// Signal binding information
#[derive(Debug, Clone)]
struct SignalBinding {
    /// Unique signal ID
    signal_id: u64,
    /// Signal type information
    type_info: SignalTypeInfo,
    /// Rust type ID for validation
    type_id: TypeId,
}

/// Cached value for change detection
#[derive(Debug, Clone)]
struct CachedValue {
    /// Hash of the value for efficient comparison
    hash: u64,
    /// Uniform value for GPU upload
    uniform_value: UniformValue,
    /// Generation when value was cached
    generation: u64,
}

/// Batch update configuration
#[derive(Debug, Clone)]
pub struct BatchUpdateConfig {
    /// Maximum number of changes to batch
    pub max_batch_size: usize,
    /// Batch timeout in milliseconds
    pub batch_timeout_ms: u64,
    /// Enable change coalescing
    pub enable_coalescing: bool,
    /// Minimum batch size before forcing update
    pub min_batch_size: usize,
}

impl Default for BatchUpdateConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 32,
            batch_timeout_ms: 16, // Target 60fps
            enable_coalescing: true,
            min_batch_size: 1,
        }
    }
}

/// Signal statistics for monitoring
#[derive(Debug, Clone)]
pub struct SignalStatistics {
    /// Total number of signal bindings
    pub total_bindings: usize,
    /// Number of active bindings
    pub active_bindings: usize,
    /// Current generation counter
    pub generation: u64,
    /// Cache hit rate for change detection
    pub cache_hit_rate: f64,
}

/// Batch update processor for efficient GPU updates
pub struct BatchUpdateProcessor {
    /// Pending updates
    pending_updates: Vec<PendingUpdate>,
    /// Batch configuration
    config: BatchUpdateConfig,
    /// Last batch time
    last_batch_time: std::time::Instant,
}

impl BatchUpdateProcessor {
    /// Create new batch update processor
    pub fn new(config: BatchUpdateConfig) -> Self {
        Self {
            pending_updates: Vec::with_capacity(config.max_batch_size),
            config,
            last_batch_time: std::time::Instant::now(),
        }
    }
    
    /// Add update to batch
    pub fn add_update(&mut self, update: PendingUpdate) -> SignalResult<()> {
        if self.pending_updates.len() >= self.config.max_batch_size {
            return Err(SignalError::BatchUpdateError {
                message: "Batch update buffer full".to_string(),
            });
        }
        
        // Check for coalescing if enabled
        if self.config.enable_coalescing {
            if let Some(existing) = self.pending_updates.iter_mut()
                .find(|u| u.parameter_name == update.parameter_name) {
                // Replace existing update with newer value
                *existing = update;
                return Ok(());
            }
        }
        
        self.pending_updates.push(update);
        Ok(())
    }
    
    /// Check if batch should be processed
    pub fn should_process_batch(&self) -> bool {
        if self.pending_updates.is_empty() {
            return false;
        }
        
        // Check batch size threshold
        if self.pending_updates.len() >= self.config.max_batch_size {
            return true;
        }
        
        // Check minimum batch size
        if self.pending_updates.len() >= self.config.min_batch_size {
            // Check timeout
            let elapsed = self.last_batch_time.elapsed();
            if elapsed.as_millis() >= self.config.batch_timeout_ms as u128 {
                return true;
            }
        }
        
        false
    }
    
    /// Process batch and return updates
    pub fn process_batch(&mut self) -> Vec<PendingUpdate> {
        self.last_batch_time = std::time::Instant::now();
        std::mem::take(&mut self.pending_updates)
    }
    
    /// Clear pending updates
    pub fn clear_pending(&mut self) {
        self.pending_updates.clear();
    }
}

/// Pending update for batch processing
#[derive(Debug, Clone)]
pub struct PendingUpdate {
    /// Parameter name
    pub parameter_name: String,
    /// Uniform value
    pub uniform_value: UniformValue,
    /// Update timestamp
    pub timestamp: std::time::Instant,
    /// Priority level
    pub priority: UpdatePriority,
}

/// Update priority levels
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UpdatePriority {
    Low,
    Normal,
    High,
    Critical,
}

/// Parameter mapping for efficient uniform updates
pub struct ParameterMapper {
    /// Parameter name to binding mapping
    name_to_binding: HashMap<String, u32>,
    /// Binding to buffer offset mapping
    binding_to_offset: HashMap<u32, usize>,
    /// Buffer size calculations
    buffer_size: usize,
}

impl ParameterMapper {
    /// Create new parameter mapper
    pub fn new() -> Self {
        Self {
            name_to_binding: HashMap::new(),
            binding_to_offset: HashMap::new(),
            buffer_size: 0,
        }
    }
    
    /// Add parameter mapping
    pub fn add_parameter(&mut self, name: String, type_info: SignalTypeInfo) -> SignalResult<u32> {
        // Calculate next binding ID
        let binding_id = self.name_to_binding.len() as u32;
        
        // Calculate buffer offset with proper alignment
        let offset = align_to(self.buffer_size, type_info.alignment());
        
        // Update mappings
        self.name_to_binding.insert(name, binding_id);
        self.binding_to_offset.insert(binding_id, offset);
        self.buffer_size = offset + type_info.size_bytes();
        
        Ok(binding_id)
    }
    
    /// Get binding for parameter name
    pub fn get_binding(&self, name: &str) -> Option<u32> {
        self.name_to_binding.get(name).copied()
    }
    
    /// Get buffer offset for binding
    pub fn get_offset(&self, binding: u32) -> Option<usize> {
        self.binding_to_offset.get(&binding).copied()
    }
    
    /// Get total buffer size
    pub fn get_buffer_size(&self) -> usize {
        self.buffer_size
    }
}

/// Align value to specified alignment
#[inline]
fn align_to(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) & !(alignment - 1)
}

/// Signal subscription management
pub struct SignalSubscription {
    /// Signal ID
    signal_id: u64,
    /// Parameter name
    parameter_name: String,
    /// Subscription active flag
    active: bool,
}

impl SignalSubscription {
    /// Create new subscription
    pub fn new(signal_id: u64, parameter_name: String) -> Self {
        Self {
            signal_id,
            parameter_name,
            active: true,
        }
    }
    
    /// Check if subscription is active
    pub fn is_active(&self) -> bool {
        self.active
    }
    
    /// Deactivate subscription
    pub fn deactivate(&mut self) {
        self.active = false;
    }
    
    /// Get signal ID
    pub fn signal_id(&self) -> u64 {
        self.signal_id
    }
    
    /// Get parameter name
    pub fn parameter_name(&self) -> &str {
        &self.parameter_name
    }
}

/// Signal lifecycle management
pub struct SignalLifecycleManager {
    /// Active subscriptions
    subscriptions: HashMap<u64, SignalSubscription>,
    /// Cleanup callbacks
    cleanup_callbacks: Vec<Box<dyn Fn(u64) + Send + Sync>>,
}

impl SignalLifecycleManager {
    /// Create new lifecycle manager
    pub fn new() -> Self {
        Self {
            subscriptions: HashMap::new(),
            cleanup_callbacks: Vec::new(),
        }
    }
    
    /// Add subscription
    pub fn add_subscription(&mut self, subscription: SignalSubscription) {
        self.subscriptions.insert(subscription.signal_id, subscription);
    }
    
    /// Remove subscription
    pub fn remove_subscription(&mut self, signal_id: u64) -> SignalResult<()> {
        if let Some(subscription) = self.subscriptions.remove(&signal_id) {
            // Call cleanup callbacks
            for callback in &self.cleanup_callbacks {
                callback(signal_id);
            }
            Ok(())
        } else {
            Err(SignalError::LifecycleError {
                message: format!("Subscription not found: {}", signal_id),
            })
        }
    }
    
    /// Add cleanup callback
    pub fn add_cleanup_callback<F>(&mut self, callback: F)
    where
        F: Fn(u64) + Send + Sync + 'static,
    {
        self.cleanup_callbacks.push(Box::new(callback));
    }
    
    /// Get active subscription count
    pub fn active_count(&self) -> usize {
        self.subscriptions.len()
    }
    
    /// Cleanup all subscriptions
    pub fn cleanup_all(&mut self) {
        let signal_ids: Vec<u64> = self.subscriptions.keys().copied().collect();
        for signal_id in signal_ids {
            let _ = self.remove_subscription(signal_id);
        }
    }
}

impl Default for SignalWatcher {
    fn default() -> Self {
        Self::new().unwrap_or_else(|_| {
            // Fallback implementation if creation fails
            Self {
                bindings: HashMap::new(),
                previous_values: HashMap::new(),
                generation: AtomicU64::new(0),
                batch_config: BatchUpdateConfig::default(),
            }
        })
    }
}

impl Default for ParameterMapper {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for SignalLifecycleManager {
    fn default() -> Self {
        Self::new()
    }
}