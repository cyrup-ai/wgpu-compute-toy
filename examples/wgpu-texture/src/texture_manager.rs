// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! GPU texture resource management for wgpu-texture library
//! 
//! Provides efficient GPU texture allocation, deallocation, and recycling with
//! memory pressure monitoring and automatic cleanup. Designed for blazing-fast
//! performance with zero-allocation optimizations and resource reuse.

use crate::errors::{TextureError, TextureResult};
use crate::memory_pool::MemoryPool;
use wgpu::{Device, Queue, Texture, TextureView, TextureDescriptor, TextureFormat, TextureUsages, Extent3d};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Unique texture identifier
pub type TextureId = u64;

/// GPU texture resource manager
/// 
/// Provides efficient texture allocation, deallocation, and recycling with
/// memory pressure monitoring and automatic cleanup. Optimized for bandwidth.wgsl
/// as primary demonstration with zero-allocation resource management.
pub struct TextureManager {
    /// GPU device reference
    device: Arc<Device>,
    /// GPU queue reference
    queue: Arc<Queue>,
    /// Active textures
    textures: HashMap<TextureId, TextureResource>,
    /// Texture recycling pool
    recycling_pool: TextureRecyclingPool,
    /// Memory pressure monitor
    memory_monitor: MemoryPressureMonitor,
    /// Resource statistics
    statistics: ResourceStatistics,
    /// Texture ID generator
    next_texture_id: AtomicU64,
    /// Cleanup configuration
    cleanup_config: CleanupConfig,
}

impl TextureManager {
    /// Create new texture manager
    /// 
    /// # Arguments
    /// * `device` - GPU device reference
    /// * `queue` - GPU queue reference
    /// 
    /// # Returns
    /// * `Ok(TextureManager)` - Successfully created manager
    /// * `Err(TextureError)` - Failed to initialize manager
    pub fn new(device: Arc<Device>, queue: Arc<Queue>) -> TextureResult<Self> {
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            textures: HashMap::with_capacity(64), // Pre-allocate for typical usage
            recycling_pool: TextureRecyclingPool::new(),
            memory_monitor: MemoryPressureMonitor::new(),
            statistics: ResourceStatistics::new(),
            next_texture_id: AtomicU64::new(1),
            cleanup_config: CleanupConfig::default(),
        })
    }
    
    /// Allocate new texture resource
    /// 
    /// # Arguments
    /// * `descriptor` - Texture descriptor
    /// * `label` - Debug label for texture
    /// 
    /// # Returns
    /// * `Ok(TextureId)` - Successfully allocated texture ID
    /// * `Err(TextureError)` - Failed to allocate texture
    pub fn allocate_texture(&mut self, descriptor: &TextureDescriptor, label: Option<&str>) -> TextureResult<TextureId> {
        self.statistics.allocation_requests.fetch_add(1, Ordering::Relaxed);
        
        // Try to get texture from recycling pool first
        if let Some(recycled_texture) = self.recycling_pool.get_compatible_texture(descriptor) {
            let texture_id = self.generate_texture_id();
            
            let resource = TextureResource {
                texture: recycled_texture.texture,
                view: recycled_texture.view,
                descriptor: descriptor.clone(),
                reference_count: AtomicUsize::new(1),
                created_at: Instant::now(),
                last_used: Instant::now(),
                memory_usage: Self::calculate_memory_usage(descriptor),
                label: label.map(|s| s.to_string()),
            };
            
            self.textures.insert(texture_id, resource);
            self.statistics.recycled_allocations.fetch_add(1, Ordering::Relaxed);
            
            return Ok(texture_id);
        }
        
        // Create new texture
        let texture = self.device.create_texture(descriptor);
        let view = texture.create_view(&Default::default());
        let texture_id = self.generate_texture_id();
        
        let resource = TextureResource {
            texture,
            view,
            descriptor: descriptor.clone(),
            reference_count: AtomicUsize::new(1),
            created_at: Instant::now(),
            last_used: Instant::now(),
            memory_usage: Self::calculate_memory_usage(descriptor),
            label: label.map(|s| s.to_string()),
        };
        
        self.textures.insert(texture_id, resource);
        self.statistics.new_allocations.fetch_add(1, Ordering::Relaxed);
        
        // Update memory usage
        self.memory_monitor.add_allocation(resource.memory_usage);
        
        Ok(texture_id)
    }
    
    /// Deallocate texture resource
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID to deallocate
    /// 
    /// # Returns
    /// * `Ok(())` - Successfully deallocated texture
    /// * `Err(TextureError)` - Failed to deallocate texture
    pub fn deallocate_texture(&mut self, texture_id: TextureId) -> TextureResult<()> {
        self.statistics.deallocation_requests.fetch_add(1, Ordering::Relaxed);
        
        if let Some(resource) = self.textures.remove(&texture_id) {
            let ref_count = resource.reference_count.load(Ordering::Relaxed);
            
            if ref_count > 1 {
                // Still has references, return to textures map
                self.textures.insert(texture_id, resource);
                return Err(TextureError::ResourceError {
                    message: format!("Texture {} still has {} references", texture_id, ref_count),
                });
            }
            
            // Try to recycle texture
            if self.recycling_pool.can_recycle(&resource.descriptor) {
                let recycled_texture = RecycledTexture {
                    texture: resource.texture,
                    view: resource.view,
                    descriptor: resource.descriptor.clone(),
                    recycled_at: Instant::now(),
                };
                
                self.recycling_pool.add_texture(recycled_texture)?;
                self.statistics.recycled_deallocations.fetch_add(1, Ordering::Relaxed);
            } else {
                // Texture cannot be recycled, drop it
                self.statistics.destroyed_deallocations.fetch_add(1, Ordering::Relaxed);
            }
            
            // Update memory usage
            self.memory_monitor.remove_allocation(resource.memory_usage);
            
            Ok(())
        } else {
            Err(TextureError::ResourceError {
                message: format!("Texture {} not found", texture_id),
            })
        }
    }
    
    /// Get texture reference
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID to get
    /// 
    /// # Returns
    /// * `Ok(&Texture)` - Successfully retrieved texture
    /// * `Err(TextureError)` - Texture not found
    pub fn get_texture(&self, texture_id: TextureId) -> TextureResult<&Texture> {
        if let Some(resource) = self.textures.get(&texture_id) {
            Ok(&resource.texture)
        } else {
            Err(TextureError::ResourceError {
                message: format!("Texture {} not found", texture_id),
            })
        }
    }
    
    /// Get texture view reference
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID to get view for
    /// 
    /// # Returns
    /// * `Ok(&TextureView)` - Successfully retrieved texture view
    /// * `Err(TextureError)` - Texture not found
    pub fn get_texture_view(&self, texture_id: TextureId) -> TextureResult<&TextureView> {
        if let Some(resource) = self.textures.get(&texture_id) {
            Ok(&resource.view)
        } else {
            Err(TextureError::ResourceError {
                message: format!("Texture {} not found", texture_id),
            })
        }
    }
    
    /// Add reference to texture
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID to add reference to
    /// 
    /// # Returns
    /// * `Ok(())` - Successfully added reference
    /// * `Err(TextureError)` - Texture not found
    pub fn add_reference(&mut self, texture_id: TextureId) -> TextureResult<()> {
        if let Some(resource) = self.textures.get_mut(&texture_id) {
            resource.reference_count.fetch_add(1, Ordering::Relaxed);
            resource.last_used = Instant::now();
            Ok(())
        } else {
            Err(TextureError::ResourceError {
                message: format!("Texture {} not found", texture_id),
            })
        }
    }
    
    /// Remove reference from texture
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID to remove reference from
    /// 
    /// # Returns
    /// * `Ok(usize)` - Remaining reference count
    /// * `Err(TextureError)` - Texture not found
    pub fn remove_reference(&mut self, texture_id: TextureId) -> TextureResult<usize> {
        if let Some(resource) = self.textures.get_mut(&texture_id) {
            let prev_count = resource.reference_count.fetch_sub(1, Ordering::Relaxed);
            
            if prev_count == 0 {
                return Err(TextureError::ResourceError {
                    message: format!("Texture {} reference count underflow", texture_id),
                });
            }
            
            Ok(prev_count - 1)
        } else {
            Err(TextureError::ResourceError {
                message: format!("Texture {} not found", texture_id),
            })
        }
    }
    
    /// Perform cleanup based on memory pressure and age
    /// 
    /// # Returns
    /// * `Ok(usize)` - Number of textures cleaned up
    /// * `Err(TextureError)` - Cleanup failed
    pub fn cleanup(&mut self) -> TextureResult<usize> {
        let mut cleaned_up = 0;
        let now = Instant::now();
        
        // Get pressure level
        let pressure_level = self.memory_monitor.get_pressure_level();
        
        // Determine cleanup threshold based on pressure
        let cleanup_threshold = match pressure_level {
            PressureLevel::Low => self.cleanup_config.low_pressure_threshold,
            PressureLevel::Medium => self.cleanup_config.medium_pressure_threshold,
            PressureLevel::High => self.cleanup_config.high_pressure_threshold,
            PressureLevel::Critical => Duration::from_secs(0), // Clean up everything
        };
        
        // Collect textures to clean up
        let mut to_cleanup = Vec::new();
        
        for (texture_id, resource) in &self.textures {
            let age = now.duration_since(resource.last_used);
            let ref_count = resource.reference_count.load(Ordering::Relaxed);
            
            if ref_count == 0 && age > cleanup_threshold {
                to_cleanup.push(*texture_id);
            }
        }
        
        // Clean up identified textures
        for texture_id in to_cleanup {
            if let Ok(()) = self.deallocate_texture(texture_id) {
                cleaned_up += 1;
            }
        }
        
        // Clean up recycling pool
        let recycled_cleaned = self.recycling_pool.cleanup(&self.cleanup_config)?;
        cleaned_up += recycled_cleaned;
        
        self.statistics.cleanup_runs.fetch_add(1, Ordering::Relaxed);
        self.statistics.textures_cleaned_up.fetch_add(cleaned_up, Ordering::Relaxed);
        
        Ok(cleaned_up)
    }
    
    /// Get memory usage statistics
    /// 
    /// # Returns
    /// Memory usage information
    pub fn get_memory_usage(&self) -> MemoryUsage {
        self.memory_monitor.get_usage()
    }
    
    /// Get resource statistics
    /// 
    /// # Returns
    /// Resource management statistics
    pub fn get_statistics(&self) -> ResourceStatistics {
        self.statistics.clone()
    }
    
    /// Generate unique texture ID
    fn generate_texture_id(&self) -> TextureId {
        self.next_texture_id.fetch_add(1, Ordering::Relaxed)
    }
    
    /// Calculate memory usage for texture descriptor
    fn calculate_memory_usage(descriptor: &TextureDescriptor) -> usize {
        let format_size = match descriptor.format {
            TextureFormat::Rgba8Unorm => 4,
            TextureFormat::Rgba8UnormSrgb => 4,
            TextureFormat::Bgra8Unorm => 4,
            TextureFormat::Bgra8UnormSrgb => 4,
            TextureFormat::Rgba16Float => 8,
            TextureFormat::Rgba32Float => 16,
            TextureFormat::R32Float => 4,
            TextureFormat::Rg32Float => 8,
            TextureFormat::Rgb32Float => 12,
            _ => 4, // Default to 4 bytes per pixel
        };
        
        let mut total_size = 0;
        let mut width = descriptor.size.width as usize;
        let mut height = descriptor.size.height as usize;
        let depth = descriptor.size.depth_or_array_layers as usize;
        
        // Calculate size for all mip levels
        for _ in 0..descriptor.mip_level_count {
            total_size += width * height * depth * format_size;
            width = (width / 2).max(1);
            height = (height / 2).max(1);
        }
        
        total_size
    }
}

/// Texture resource with metadata
struct TextureResource {
    /// GPU texture
    texture: Texture,
    /// Default texture view
    view: TextureView,
    /// Texture descriptor
    descriptor: TextureDescriptor<'static>,
    /// Reference count
    reference_count: AtomicUsize,
    /// Creation timestamp
    created_at: Instant,
    /// Last usage timestamp
    last_used: Instant,
    /// Memory usage in bytes
    memory_usage: usize,
    /// Debug label
    label: Option<String>,
}

/// Texture recycling pool for efficient resource reuse
struct TextureRecyclingPool {
    /// Recycled textures by format and size
    recycled_textures: HashMap<TextureKey, Vec<RecycledTexture>>,
    /// Pool statistics
    pool_hits: AtomicU64,
    pool_misses: AtomicU64,
    /// Maximum pool size per texture type
    max_pool_size: usize,
}

impl TextureRecyclingPool {
    /// Create new recycling pool
    fn new() -> Self {
        Self {
            recycled_textures: HashMap::new(),
            pool_hits: AtomicU64::new(0),
            pool_misses: AtomicU64::new(0),
            max_pool_size: 16, // Limit pool size to avoid excessive memory usage
        }
    }
    
    /// Get compatible texture from pool
    fn get_compatible_texture(&mut self, descriptor: &TextureDescriptor) -> Option<RecycledTexture> {
        let key = TextureKey::from_descriptor(descriptor);
        
        if let Some(textures) = self.recycled_textures.get_mut(&key) {
            if let Some(texture) = textures.pop() {
                self.pool_hits.fetch_add(1, Ordering::Relaxed);
                return Some(texture);
            }
        }
        
        self.pool_misses.fetch_add(1, Ordering::Relaxed);
        None
    }
    
    /// Add texture to recycling pool
    fn add_texture(&mut self, texture: RecycledTexture) -> TextureResult<()> {
        let key = TextureKey::from_descriptor(&texture.descriptor);
        
        let textures = self.recycled_textures.entry(key).or_insert_with(Vec::new);
        
        if textures.len() < self.max_pool_size {
            textures.push(texture);
            Ok(())
        } else {
            // Pool is full, drop the texture
            Ok(())
        }
    }
    
    /// Check if texture can be recycled
    fn can_recycle(&self, descriptor: &TextureDescriptor) -> bool {
        // Only recycle common texture formats and sizes
        matches!(descriptor.format, 
            TextureFormat::Rgba8Unorm |
            TextureFormat::Rgba8UnormSrgb |
            TextureFormat::Bgra8Unorm |
            TextureFormat::Bgra8UnormSrgb |
            TextureFormat::Rgba16Float |
            TextureFormat::Rgba32Float
        ) && descriptor.size.width <= 2048 && descriptor.size.height <= 2048
    }
    
    /// Cleanup old recycled textures
    fn cleanup(&mut self, config: &CleanupConfig) -> TextureResult<usize> {
        let mut cleaned_up = 0;
        let now = Instant::now();
        
        for textures in self.recycled_textures.values_mut() {
            textures.retain(|texture| {
                let age = now.duration_since(texture.recycled_at);
                let keep = age < config.recycling_timeout;
                
                if !keep {
                    cleaned_up += 1;
                }
                
                keep
            });
        }
        
        // Remove empty entries
        self.recycled_textures.retain(|_, textures| !textures.is_empty());
        
        Ok(cleaned_up)
    }
    
    /// Get pool statistics
    fn get_statistics(&self) -> PoolStatistics {
        PoolStatistics {
            pool_hits: self.pool_hits.load(Ordering::Relaxed),
            pool_misses: self.pool_misses.load(Ordering::Relaxed),
            total_recycled: self.recycled_textures.values().map(|v| v.len()).sum(),
            pool_types: self.recycled_textures.len(),
        }
    }
}

/// Recycled texture entry
struct RecycledTexture {
    /// GPU texture
    texture: Texture,
    /// Default texture view
    view: TextureView,
    /// Texture descriptor
    descriptor: TextureDescriptor<'static>,
    /// Recycling timestamp
    recycled_at: Instant,
}

/// Texture key for recycling pool indexing
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct TextureKey {
    /// Texture format
    format: TextureFormat,
    /// Texture dimensions
    size: Extent3d,
    /// Usage flags
    usage: TextureUsages,
    /// Mip level count
    mip_level_count: u32,
    /// Sample count
    sample_count: u32,
}

impl TextureKey {
    /// Create texture key from descriptor
    fn from_descriptor(descriptor: &TextureDescriptor) -> Self {
        Self {
            format: descriptor.format,
            size: descriptor.size,
            usage: descriptor.usage,
            mip_level_count: descriptor.mip_level_count,
            sample_count: descriptor.sample_count,
        }
    }
}

/// Memory pressure monitoring
struct MemoryPressureMonitor {
    /// Current memory usage
    current_usage: AtomicUsize,
    /// Peak memory usage
    peak_usage: AtomicUsize,
    /// Allocation count
    allocation_count: AtomicUsize,
    /// Memory pressure thresholds
    pressure_thresholds: PressureThresholds,
}

impl MemoryPressureMonitor {
    /// Create new memory pressure monitor
    fn new() -> Self {
        Self {
            current_usage: AtomicUsize::new(0),
            peak_usage: AtomicUsize::new(0),
            allocation_count: AtomicUsize::new(0),
            pressure_thresholds: PressureThresholds::default(),
        }
    }
    
    /// Add memory allocation
    fn add_allocation(&self, size: usize) {
        let new_usage = self.current_usage.fetch_add(size, Ordering::Relaxed) + size;
        
        // Update peak usage
        loop {
            let current_peak = self.peak_usage.load(Ordering::Relaxed);
            if new_usage <= current_peak {
                break;
            }
            
            if self.peak_usage.compare_exchange_weak(
                current_peak, 
                new_usage, 
                Ordering::Relaxed, 
                Ordering::Relaxed
            ).is_ok() {
                break;
            }
        }
        
        self.allocation_count.fetch_add(1, Ordering::Relaxed);
    }
    
    /// Remove memory allocation
    fn remove_allocation(&self, size: usize) {
        self.current_usage.fetch_sub(size, Ordering::Relaxed);
        self.allocation_count.fetch_sub(1, Ordering::Relaxed);
    }
    
    /// Get current pressure level
    fn get_pressure_level(&self) -> PressureLevel {
        let usage = self.current_usage.load(Ordering::Relaxed);
        
        if usage >= self.pressure_thresholds.critical {
            PressureLevel::Critical
        } else if usage >= self.pressure_thresholds.high {
            PressureLevel::High
        } else if usage >= self.pressure_thresholds.medium {
            PressureLevel::Medium
        } else {
            PressureLevel::Low
        }
    }
    
    /// Get memory usage information
    fn get_usage(&self) -> MemoryUsage {
        MemoryUsage {
            current: self.current_usage.load(Ordering::Relaxed),
            peak: self.peak_usage.load(Ordering::Relaxed),
            allocation_count: self.allocation_count.load(Ordering::Relaxed),
            pressure_level: self.get_pressure_level(),
        }
    }
}

/// Memory pressure levels
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressureLevel {
    Low,
    Medium,
    High,
    Critical,
}

/// Memory pressure thresholds
struct PressureThresholds {
    /// Medium pressure threshold (64 MB)
    medium: usize,
    /// High pressure threshold (128 MB)
    high: usize,
    /// Critical pressure threshold (256 MB)
    critical: usize,
}

impl Default for PressureThresholds {
    fn default() -> Self {
        Self {
            medium: 64 * 1024 * 1024,   // 64 MB
            high: 128 * 1024 * 1024,   // 128 MB
            critical: 256 * 1024 * 1024, // 256 MB
        }
    }
}

/// Memory usage information
#[derive(Debug, Clone)]
pub struct MemoryUsage {
    /// Current memory usage in bytes
    pub current: usize,
    /// Peak memory usage in bytes
    pub peak: usize,
    /// Number of active allocations
    pub allocation_count: usize,
    /// Current pressure level
    pub pressure_level: PressureLevel,
}

/// Resource management statistics
#[derive(Debug, Clone)]
pub struct ResourceStatistics {
    /// Total allocation requests
    pub allocation_requests: AtomicU64,
    /// New allocations (not recycled)
    pub new_allocations: AtomicU64,
    /// Recycled allocations
    pub recycled_allocations: AtomicU64,
    /// Total deallocation requests
    pub deallocation_requests: AtomicU64,
    /// Recycled deallocations
    pub recycled_deallocations: AtomicU64,
    /// Destroyed deallocations
    pub destroyed_deallocations: AtomicU64,
    /// Number of cleanup runs
    pub cleanup_runs: AtomicU64,
    /// Total textures cleaned up
    pub textures_cleaned_up: AtomicU64,
}

impl ResourceStatistics {
    /// Create new statistics
    fn new() -> Self {
        Self {
            allocation_requests: AtomicU64::new(0),
            new_allocations: AtomicU64::new(0),
            recycled_allocations: AtomicU64::new(0),
            deallocation_requests: AtomicU64::new(0),
            recycled_deallocations: AtomicU64::new(0),
            destroyed_deallocations: AtomicU64::new(0),
            cleanup_runs: AtomicU64::new(0),
            textures_cleaned_up: AtomicU64::new(0),
        }
    }
    
    /// Get recycling rate
    pub fn recycling_rate(&self) -> f64 {
        let total = self.allocation_requests.load(Ordering::Relaxed);
        let recycled = self.recycled_allocations.load(Ordering::Relaxed);
        
        if total > 0 {
            recycled as f64 / total as f64
        } else {
            0.0
        }
    }
    
    /// Get cleanup efficiency
    pub fn cleanup_efficiency(&self) -> f64 {
        let cleanup_runs = self.cleanup_runs.load(Ordering::Relaxed);
        let textures_cleaned = self.textures_cleaned_up.load(Ordering::Relaxed);
        
        if cleanup_runs > 0 {
            textures_cleaned as f64 / cleanup_runs as f64
        } else {
            0.0
        }
    }
}

/// Pool statistics
#[derive(Debug, Clone)]
pub struct PoolStatistics {
    /// Pool hits
    pub pool_hits: u64,
    /// Pool misses
    pub pool_misses: u64,
    /// Total recycled textures
    pub total_recycled: usize,
    /// Number of pool types
    pub pool_types: usize,
}

/// Cleanup configuration
#[derive(Debug, Clone)]
pub struct CleanupConfig {
    /// Low pressure cleanup threshold
    pub low_pressure_threshold: Duration,
    /// Medium pressure cleanup threshold
    pub medium_pressure_threshold: Duration,
    /// High pressure cleanup threshold
    pub high_pressure_threshold: Duration,
    /// Recycling timeout
    pub recycling_timeout: Duration,
}

impl Default for CleanupConfig {
    fn default() -> Self {
        Self {
            low_pressure_threshold: Duration::from_secs(300),  // 5 minutes
            medium_pressure_threshold: Duration::from_secs(60), // 1 minute
            high_pressure_threshold: Duration::from_secs(10),   // 10 seconds
            recycling_timeout: Duration::from_secs(120),        // 2 minutes
        }
    }
}

/// RAII texture handle with automatic reference counting
pub struct TextureHandle {
    /// Texture ID
    texture_id: TextureId,
    /// Manager reference
    manager: *mut TextureManager,
}

impl TextureHandle {
    /// Create new texture handle
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID
    /// * `manager` - Texture manager reference
    /// 
    /// # Returns
    /// New texture handle
    pub fn new(texture_id: TextureId, manager: &mut TextureManager) -> Self {
        Self {
            texture_id,
            manager: manager as *mut TextureManager,
        }
    }
    
    /// Get texture ID
    pub fn texture_id(&self) -> TextureId {
        self.texture_id
    }
    
    /// Get texture reference
    pub fn texture(&self) -> TextureResult<&Texture> {
        unsafe {
            (*self.manager).get_texture(self.texture_id)
        }
    }
    
    /// Get texture view reference
    pub fn view(&self) -> TextureResult<&TextureView> {
        unsafe {
            (*self.manager).get_texture_view(self.texture_id)
        }
    }
}

impl Clone for TextureHandle {
    fn clone(&self) -> Self {
        // Add reference when cloning
        unsafe {
            let _ = (*self.manager).add_reference(self.texture_id);
        }
        
        Self {
            texture_id: self.texture_id,
            manager: self.manager,
        }
    }
}

impl Drop for TextureHandle {
    fn drop(&mut self) {
        // Remove reference when dropping
        unsafe {
            if let Ok(ref_count) = (*self.manager).remove_reference(self.texture_id) {
                if ref_count == 0 {
                    // Last reference, texture can be deallocated
                    let _ = (*self.manager).deallocate_texture(self.texture_id);
                }
            }
        }
    }
}

unsafe impl Send for TextureHandle {}
unsafe impl Sync for TextureHandle {}

impl Default for TextureManager {
    fn default() -> Self {
        // This should not be used in practice - TextureManager needs GPU device and queue
        panic!("TextureManager requires GPU device and queue for initialization");
    }
}