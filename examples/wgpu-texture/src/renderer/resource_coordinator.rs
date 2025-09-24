// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Resource lifecycle coordinator for multi-component architecture
//! 
//! Coordinates GPU resource allocation, memory pool integration, resource cleanup,
//! and pressure handling across all renderer components. Fixes TextureManager 
//! device/queue parameter issues and integrates memory pool management.

use crate::errors::{TextureError, TextureResult};
use crate::memory_pool::MemoryPool;
use crate::texture_manager::{TextureManager, TextureId, MemoryUsage};
use wgpu::{Device, Queue};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Resource coordination component
/// 
/// Manages GPU resources, memory pools, and resource lifecycle across all
/// renderer components with proper device/queue parameter handling.
pub struct ResourceCoordinator {
    /// GPU device reference
    device: Arc<Device>,
    /// GPU queue reference
    queue: Arc<Queue>,
    /// Memory pool for zero-allocation operations
    memory_pool: MemoryPool,
    /// Texture manager with proper GPU parameters
    texture_manager: TextureManager,
    /// Resource usage tracker
    usage_tracker: ResourceUsageTracker,
    /// Cleanup scheduler
    cleanup_scheduler: CleanupScheduler,
    /// Coordination statistics
    stats: CoordinationStats,
}

impl ResourceCoordinator {
    /// Create new resource coordinator with GPU parameters
    /// 
    /// This fixes the TextureManager initialization issue by providing
    /// proper device and queue parameters from the renderer.
    /// 
    /// # Arguments
    /// * `device` - GPU device reference
    /// * `queue` - GPU queue reference
    /// 
    /// # Returns
    /// * `Ok(ResourceCoordinator)` - Successfully created coordinator
    /// * `Err(TextureError)` - Failed to initialize coordinator
    pub fn new(device: Arc<Device>, queue: Arc<Queue>) -> TextureResult<Self> {
        // Create memory pool for zero-allocation operations
        let memory_pool = MemoryPool::new()?;
        
        // Create texture manager with proper GPU parameters
        let texture_manager = TextureManager::new(device.clone(), queue.clone())?;
        
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            memory_pool,
            texture_manager,
            usage_tracker: ResourceUsageTracker::new(),
            cleanup_scheduler: CleanupScheduler::new(),
            stats: CoordinationStats::new(),
        })
    }
    
    /// Get memory pool reference for other components
    /// 
    /// # Returns
    /// Reference to the managed memory pool
    pub fn get_memory_pool(&self) -> &MemoryPool {
        &self.memory_pool
    }
    
    /// Get texture manager reference for other components
    /// 
    /// # Returns
    /// Reference to the managed texture manager
    pub fn get_texture_manager(&mut self) -> &mut TextureManager {
        &mut self.texture_manager
    }
    
    /// Allocate GPU texture resource
    /// 
    /// # Arguments
    /// * `descriptor` - Texture descriptor
    /// * `label` - Debug label for texture
    /// 
    /// # Returns
    /// * `Ok(TextureId)` - Successfully allocated texture ID
    /// * `Err(TextureError)` - Failed to allocate texture
    pub fn allocate_texture(
        &mut self, 
        descriptor: &wgpu::TextureDescriptor, 
        label: Option<&str>
    ) -> TextureResult<TextureId> {
        self.stats.allocation_requests.fetch_add(1, Ordering::Relaxed);
        
        // Check memory pressure before allocation
        self.handle_memory_pressure()?;
        
        // Allocate texture through texture manager
        let texture_id = self.texture_manager.allocate_texture(descriptor, label)?;
        
        // Update usage tracking
        self.usage_tracker.record_allocation(descriptor);
        
        self.stats.successful_allocations.fetch_add(1, Ordering::Relaxed);
        Ok(texture_id)
    }
    
    /// Deallocate GPU texture resource
    /// 
    /// # Arguments
    /// * `texture_id` - Texture ID to deallocate
    /// 
    /// # Returns
    /// * `Ok(())` - Successfully deallocated texture
    /// * `Err(TextureError)` - Failed to deallocate texture
    pub fn deallocate_texture(&mut self, texture_id: TextureId) -> TextureResult<()> {
        self.stats.deallocation_requests.fetch_add(1, Ordering::Relaxed);
        
        // Deallocate texture through texture manager
        self.texture_manager.deallocate_texture(texture_id)?;
        
        // Update usage tracking
        self.usage_tracker.record_deallocation();
        
        self.stats.successful_deallocations.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    
    /// Handle memory pressure across all managed resources
    /// 
    /// # Returns
    /// * `Ok(())` - Memory pressure handled successfully
    /// * `Err(TextureError)` - Failed to handle memory pressure
    pub fn handle_memory_pressure(&mut self) -> TextureResult<()> {
        // Check memory pool pressure
        self.memory_pool.handle_memory_pressure()?;
        
        // Check texture manager pressure and cleanup if needed
        let memory_usage = self.texture_manager.get_memory_usage();
        if self.is_memory_pressure_critical(&memory_usage) {
            let cleaned_up = self.texture_manager.cleanup()?;
            self.stats.pressure_cleanups.fetch_add(cleaned_up as u64, Ordering::Relaxed);
        }
        
        Ok(())
    }
    
    /// Check if memory pressure is critical
    fn is_memory_pressure_critical(&self, usage: &MemoryUsage) -> bool {
        match usage.pressure_level {
            crate::texture_manager::PressureLevel::High | 
            crate::texture_manager::PressureLevel::Critical => true,
            _ => false,
        }
    }
    
    /// Schedule periodic cleanup
    /// 
    /// # Arguments
    /// * `interval` - Cleanup interval
    /// 
    /// # Returns
    /// * `Ok(())` - Cleanup scheduled successfully
    /// * `Err(TextureError)` - Failed to schedule cleanup
    pub fn schedule_cleanup(&mut self, interval: Duration) -> TextureResult<()> {
        self.cleanup_scheduler.schedule_cleanup(interval);
        Ok(())
    }
    
    /// Perform immediate cleanup of all managed resources
    /// 
    /// # Returns
    /// * `Ok(())` - Cleanup completed successfully
    /// * `Err(TextureError)` - Cleanup failed
    pub fn cleanup(&mut self) -> TextureResult<()> {
        self.stats.manual_cleanups.fetch_add(1, Ordering::Relaxed);
        
        // Cleanup texture manager
        let texture_cleanup_count = self.texture_manager.cleanup()?;
        
        // Handle memory pool pressure
        self.memory_pool.handle_memory_pressure()?;
        
        // Update statistics
        self.stats.total_cleaned_textures.fetch_add(texture_cleanup_count as u64, Ordering::Relaxed);
        
        Ok(())
    }
    
    /// Get current resource usage information
    /// 
    /// # Returns
    /// Resource usage statistics
    pub fn get_usage(&self) -> ResourceUsage {
        let memory_pool_stats = self.memory_pool.get_statistics();
        let texture_memory_usage = self.texture_manager.get_memory_usage();
        let texture_stats = self.texture_manager.get_statistics();
        
        ResourceUsage {
            memory_pool_usage: memory_pool_stats.total_requests(),
            memory_pool_failures: memory_pool_stats.total_failures(),
            texture_memory_usage: texture_memory_usage.current,
            texture_peak_usage: texture_memory_usage.peak,
            active_textures: texture_memory_usage.allocation_count,
            total_allocations: self.stats.successful_allocations.load(Ordering::Relaxed),
            total_deallocations: self.stats.successful_deallocations.load(Ordering::Relaxed),
            pressure_cleanups: self.stats.pressure_cleanups.load(Ordering::Relaxed),
            manual_cleanups: self.stats.manual_cleanups.load(Ordering::Relaxed),
        }
    }
    
    /// Get device reference
    pub fn get_device(&self) -> &Arc<Device> {
        &self.device
    }
    
    /// Get queue reference
    pub fn get_queue(&self) -> &Arc<Queue> {
        &self.queue
    }
    
    /// Check if cleanup is needed
    /// 
    /// # Returns
    /// True if cleanup should be performed
    pub fn should_cleanup(&self) -> bool {
        self.cleanup_scheduler.should_cleanup()
    }
    
    /// Update resource usage tracking
    pub fn update_usage_tracking(&mut self) {
        // Update texture manager memory usage in performance monitor
        let memory_usage = self.texture_manager.get_memory_usage();
        self.usage_tracker.update_memory_usage(memory_usage.current);
    }
    
    /// Get coordination statistics
    pub fn get_coordination_stats(&self) -> CoordinationStats {
        self.stats.clone()
    }
}

/// Resource usage tracker
struct ResourceUsageTracker {
    /// Total allocations performed
    total_allocations: AtomicU64,
    /// Total deallocations performed
    total_deallocations: AtomicU64,
    /// Current memory usage
    current_memory_usage: AtomicUsize,
    /// Peak memory usage
    peak_memory_usage: AtomicUsize,
}

impl ResourceUsageTracker {
    /// Create new usage tracker
    fn new() -> Self {
        Self {
            total_allocations: AtomicU64::new(0),
            total_deallocations: AtomicU64::new(0),
            current_memory_usage: AtomicUsize::new(0),
            peak_memory_usage: AtomicUsize::new(0),
        }
    }
    
    /// Record resource allocation
    fn record_allocation(&self, descriptor: &wgpu::TextureDescriptor) {
        self.total_allocations.fetch_add(1, Ordering::Relaxed);
        
        // Estimate memory usage for texture
        let memory_size = self.estimate_texture_memory(descriptor);
        let new_usage = self.current_memory_usage.fetch_add(memory_size, Ordering::Relaxed) + memory_size;
        
        // Update peak usage
        loop {
            let current_peak = self.peak_memory_usage.load(Ordering::Relaxed);
            if new_usage <= current_peak {
                break;
            }
            
            if self.peak_memory_usage.compare_exchange_weak(
                current_peak, 
                new_usage, 
                Ordering::Relaxed, 
                Ordering::Relaxed
            ).is_ok() {
                break;
            }
        }
    }
    
    /// Record resource deallocation
    fn record_deallocation(&self) {
        self.total_deallocations.fetch_add(1, Ordering::Relaxed);
        // Note: We don't track individual texture memory sizes for deallocation
        // This could be improved by storing allocation sizes
    }
    
    /// Update current memory usage
    fn update_memory_usage(&self, usage: usize) {
        self.current_memory_usage.store(usage, Ordering::Relaxed);
    }
    
    /// Estimate texture memory usage
    fn estimate_texture_memory(&self, descriptor: &wgpu::TextureDescriptor) -> usize {
        // Simple estimation based on format and dimensions
        let format_size = match descriptor.format {
            wgpu::TextureFormat::Rgba8Unorm => 4,
            wgpu::TextureFormat::Rgba16Float => 8,
            wgpu::TextureFormat::Rgba32Float => 16,
            _ => 4, // Default estimate
        };
        
        let width = descriptor.size.width as usize;
        let height = descriptor.size.height as usize;
        let depth = descriptor.size.depth_or_array_layers as usize;
        let mip_levels = descriptor.mip_level_count as usize;
        
        // Rough estimation including mip levels
        let base_size = width * height * depth * format_size;
        base_size + (base_size / 3) // Rough mip map overhead
    }
}

/// Cleanup scheduler for periodic resource maintenance
struct CleanupScheduler {
    /// Cleanup interval
    cleanup_interval: Duration,
    /// Last cleanup time
    last_cleanup: Instant,
    /// Automatic cleanup enabled
    auto_cleanup_enabled: bool,
}

impl CleanupScheduler {
    /// Create new cleanup scheduler
    fn new() -> Self {
        Self {
            cleanup_interval: Duration::from_secs(30), // Default 30 second interval
            last_cleanup: Instant::now(),
            auto_cleanup_enabled: true,
        }
    }
    
    /// Schedule cleanup with specified interval
    fn schedule_cleanup(&mut self, interval: Duration) {
        self.cleanup_interval = interval;
        self.last_cleanup = Instant::now();
    }
    
    /// Check if cleanup should be performed
    fn should_cleanup(&self) -> bool {
        if !self.auto_cleanup_enabled {
            return false;
        }
        
        self.last_cleanup.elapsed() >= self.cleanup_interval
    }
}

/// Coordination statistics
#[derive(Debug, Clone)]
pub struct CoordinationStats {
    /// Total allocation requests
    pub allocation_requests: AtomicU64,
    /// Successful allocations
    pub successful_allocations: AtomicU64,
    /// Total deallocation requests
    pub deallocation_requests: AtomicU64,
    /// Successful deallocations
    pub successful_deallocations: AtomicU64,
    /// Pressure-triggered cleanups
    pub pressure_cleanups: AtomicU64,
    /// Manual cleanups
    pub manual_cleanups: AtomicU64,
    /// Total textures cleaned up
    pub total_cleaned_textures: AtomicU64,
}

impl CoordinationStats {
    /// Create new coordination statistics
    fn new() -> Self {
        Self {
            allocation_requests: AtomicU64::new(0),
            successful_allocations: AtomicU64::new(0),
            deallocation_requests: AtomicU64::new(0),
            successful_deallocations: AtomicU64::new(0),
            pressure_cleanups: AtomicU64::new(0),
            manual_cleanups: AtomicU64::new(0),
            total_cleaned_textures: AtomicU64::new(0),
        }
    }
    
    /// Get allocation success rate
    pub fn allocation_success_rate(&self) -> f64 {
        let requests = self.allocation_requests.load(Ordering::Relaxed);
        let successes = self.successful_allocations.load(Ordering::Relaxed);
        
        if requests > 0 {
            successes as f64 / requests as f64
        } else {
            0.0
        }
    }
    
    /// Get deallocation success rate
    pub fn deallocation_success_rate(&self) -> f64 {
        let requests = self.deallocation_requests.load(Ordering::Relaxed);
        let successes = self.successful_deallocations.load(Ordering::Relaxed);
        
        if requests > 0 {
            successes as f64 / requests as f64
        } else {
            0.0
        }
    }
}

/// Resource usage information
#[derive(Debug, Clone)]
pub struct ResourceUsage {
    /// Memory pool usage count
    pub memory_pool_usage: usize,
    /// Memory pool failure count
    pub memory_pool_failures: usize,
    /// Current texture memory usage in bytes
    pub texture_memory_usage: usize,
    /// Peak texture memory usage in bytes
    pub texture_peak_usage: usize,
    /// Number of active textures
    pub active_textures: usize,
    /// Total allocations performed
    pub total_allocations: u64,
    /// Total deallocations performed
    pub total_deallocations: u64,
    /// Number of pressure-triggered cleanups
    pub pressure_cleanups: u64,
    /// Number of manual cleanups
    pub manual_cleanups: u64,
}