// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Performance monitoring component for renderer optimization
//! 
//! Provides frame timing, GPU performance monitoring, memory usage tracking,
//! and performance optimization recommendations for blazing-fast performance
//! constraint compliance.

use std::time::{Duration, Instant};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::collections::VecDeque;

/// Performance monitoring component
/// 
/// Tracks frame timing, memory usage, and provides optimization recommendations
/// to maintain blazing-fast performance under all conditions.
pub struct PerformanceMonitor {
    /// Frame timing data
    frame_times: VecDeque<Duration>,
    /// Update timing data
    update_times: VecDeque<Duration>,
    /// Render timing data
    render_times: VecDeque<Duration>,
    /// Memory usage tracking
    memory_tracker: MemoryTracker,
    /// Performance counters
    counters: PerformanceCounters,
    /// Configuration
    config: MonitorConfig,
    /// Current frame timer
    current_frame_start: Option<Instant>,
    /// Current update timer
    current_update_start: Option<Instant>,
    /// Current render timer
    current_render_start: Option<Instant>,
}

impl PerformanceMonitor {
    /// Create new performance monitor
    /// 
    /// # Returns
    /// * `Ok(PerformanceMonitor)` - Successfully created monitor
    /// * `Err(crate::errors::TextureError)` - Failed to initialize monitor
    pub fn new() -> Result<Self, crate::errors::TextureError> {
        Ok(Self {
            frame_times: VecDeque::with_capacity(120), // 2 seconds at 60fps
            update_times: VecDeque::with_capacity(120),
            render_times: VecDeque::with_capacity(120),
            memory_tracker: MemoryTracker::new(),
            counters: PerformanceCounters::new(),
            config: MonitorConfig::default(),
            current_frame_start: None,
            current_update_start: None,
            current_render_start: None,
        })
    }
    
    /// Start frame timing
    pub fn start_frame_timer(&mut self) -> FrameTimer {
        let start_time = Instant::now();
        self.current_frame_start = Some(start_time);
        self.counters.frames_started.fetch_add(1, Ordering::Relaxed);
        
        FrameTimer {
            start_time,
            monitor: self as *mut PerformanceMonitor,
        }
    }
    
    /// Start update timing
    pub fn start_update_timer(&mut self) -> UpdateTimer {
        let start_time = Instant::now();
        self.current_update_start = Some(start_time);
        self.counters.updates_started.fetch_add(1, Ordering::Relaxed);
        
        UpdateTimer {
            start_time,
            monitor: self as *mut PerformanceMonitor,
        }
    }
    
    /// Start render timing
    pub fn start_render_timer(&mut self) -> RenderTimer {
        let start_time = Instant::now();
        self.current_render_start = Some(start_time);
        self.counters.renders_started.fetch_add(1, Ordering::Relaxed);
        
        RenderTimer {
            start_time,
            monitor: self as *mut PerformanceMonitor,
        }
    }
    
    /// Record frame completion
    pub fn record_frame_complete(&mut self) {
        if let Some(start_time) = self.current_frame_start.take() {
            let frame_time = start_time.elapsed();
            self.add_frame_time(frame_time);
            self.counters.frames_completed.fetch_add(1, Ordering::Relaxed);
        }
    }
    
    /// Record update completion
    pub fn record_update_complete(&mut self, duration: Duration) {
        self.add_update_time(duration);
        self.counters.updates_completed.fetch_add(1, Ordering::Relaxed);
    }
    
    /// Record render completion
    pub fn record_render_complete(&mut self, duration: Duration) {
        self.add_render_time(duration);
        self.counters.renders_completed.fetch_add(1, Ordering::Relaxed);
    }
    
    /// Add frame time measurement
    fn add_frame_time(&mut self, duration: Duration) {
        if self.frame_times.len() >= self.config.max_samples {
            self.frame_times.pop_front();
        }
        self.frame_times.push_back(duration);
    }
    
    /// Add update time measurement
    fn add_update_time(&mut self, duration: Duration) {
        if self.update_times.len() >= self.config.max_samples {
            self.update_times.pop_front();
        }
        self.update_times.push_back(duration);
    }
    
    /// Add render time measurement
    fn add_render_time(&mut self, duration: Duration) {
        if self.render_times.len() >= self.config.max_samples {
            self.render_times.pop_front();
        }
        self.render_times.push_back(duration);
    }
    
    /// Get performance statistics
    pub fn get_stats(&self) -> PerformanceStats {
        PerformanceStats {
            average_frame_time: self.calculate_average(&self.frame_times),
            average_update_time: self.calculate_average(&self.update_times),
            average_render_time: self.calculate_average(&self.render_times),
            current_fps: self.calculate_fps(),
            memory_usage: self.memory_tracker.get_current_usage(),
            peak_memory_usage: self.memory_tracker.get_peak_usage(),
            frame_count: self.counters.frames_completed.load(Ordering::Relaxed),
            dropped_frames: self.calculate_dropped_frames(),
            performance_grade: self.calculate_performance_grade(),
        }
    }
    
    /// Calculate average duration
    fn calculate_average(&self, times: &VecDeque<Duration>) -> Duration {
        if times.is_empty() {
            return Duration::ZERO;
        }
        
        let total: Duration = times.iter().sum();
        total / times.len() as u32
    }
    
    /// Calculate current FPS
    fn calculate_fps(&self) -> f64 {
        if self.frame_times.is_empty() {
            return 0.0;
        }
        
        let average_frame_time = self.calculate_average(&self.frame_times);
        if average_frame_time.is_zero() {
            return 0.0;
        }
        
        1.0 / average_frame_time.as_secs_f64()
    }
    
    /// Calculate dropped frames
    fn calculate_dropped_frames(&self) -> u64 {
        let started = self.counters.frames_started.load(Ordering::Relaxed);
        let completed = self.counters.frames_completed.load(Ordering::Relaxed);
        started.saturating_sub(completed)
    }
    
    /// Calculate performance grade
    fn calculate_performance_grade(&self) -> PerformanceGrade {
        let fps = self.calculate_fps();
        let average_frame_time = self.calculate_average(&self.frame_times);
        
        // Grade based on FPS and frame time consistency
        if fps >= 60.0 && average_frame_time <= Duration::from_millis(16) {
            PerformanceGrade::Excellent
        } else if fps >= 30.0 && average_frame_time <= Duration::from_millis(33) {
            PerformanceGrade::Good
        } else if fps >= 15.0 {
            PerformanceGrade::Fair
        } else {
            PerformanceGrade::Poor
        }
    }
    
    /// Get performance recommendations
    pub fn get_recommendations(&self) -> Vec<PerformanceRecommendation> {
        let mut recommendations = Vec::new();
        let stats = self.get_stats();
        
        // FPS recommendations
        if stats.current_fps < 30.0 {
            recommendations.push(PerformanceRecommendation::ReduceComplexity);
        }
        
        // Frame time recommendations
        if stats.average_frame_time > Duration::from_millis(20) {
            recommendations.push(PerformanceRecommendation::OptimizeUpdate);
        }
        
        // Memory recommendations
        if stats.memory_usage > 256 * 1024 * 1024 { // 256MB
            recommendations.push(PerformanceRecommendation::ReduceMemoryUsage);
        }
        
        // Dropped frames recommendations
        if stats.dropped_frames > 5 {
            recommendations.push(PerformanceRecommendation::OptimizeRender);
        }
        
        recommendations
    }
    
    /// Update memory usage
    pub fn update_memory_usage(&mut self, current_usage: usize) {
        self.memory_tracker.update_usage(current_usage);
    }
    
    /// Reset all performance data
    pub fn reset(&mut self) {
        self.frame_times.clear();
        self.update_times.clear();
        self.render_times.clear();
        self.memory_tracker.reset();
        self.counters.reset();
    }
    
    /// Cleanup performance monitor resources
    pub fn cleanup(&mut self) -> Result<(), crate::errors::TextureError> {
        self.reset();
        Ok(())
    }
}

/// Memory usage tracker
struct MemoryTracker {
    /// Current memory usage in bytes
    current_usage: AtomicUsize,
    /// Peak memory usage in bytes
    peak_usage: AtomicUsize,
}

impl MemoryTracker {
    /// Create new memory tracker
    fn new() -> Self {
        Self {
            current_usage: AtomicUsize::new(0),
            peak_usage: AtomicUsize::new(0),
        }
    }
    
    /// Update current memory usage
    fn update_usage(&self, usage: usize) {
        self.current_usage.store(usage, Ordering::Relaxed);
        
        // Update peak usage if necessary
        loop {
            let current_peak = self.peak_usage.load(Ordering::Relaxed);
            if usage <= current_peak {
                break;
            }
            
            if self.peak_usage.compare_exchange_weak(
                current_peak, 
                usage, 
                Ordering::Relaxed, 
                Ordering::Relaxed
            ).is_ok() {
                break;
            }
        }
    }
    
    /// Get current memory usage
    fn get_current_usage(&self) -> usize {
        self.current_usage.load(Ordering::Relaxed)
    }
    
    /// Get peak memory usage
    fn get_peak_usage(&self) -> usize {
        self.peak_usage.load(Ordering::Relaxed)
    }
    
    /// Reset memory tracking
    fn reset(&self) {
        self.current_usage.store(0, Ordering::Relaxed);
        self.peak_usage.store(0, Ordering::Relaxed);
    }
}

/// Performance counters
struct PerformanceCounters {
    /// Frames started
    frames_started: AtomicU64,
    /// Frames completed
    frames_completed: AtomicU64,
    /// Updates started
    updates_started: AtomicU64,
    /// Updates completed
    updates_completed: AtomicU64,
    /// Renders started
    renders_started: AtomicU64,
    /// Renders completed
    renders_completed: AtomicU64,
}

impl PerformanceCounters {
    /// Create new performance counters
    fn new() -> Self {
        Self {
            frames_started: AtomicU64::new(0),
            frames_completed: AtomicU64::new(0),
            updates_started: AtomicU64::new(0),
            updates_completed: AtomicU64::new(0),
            renders_started: AtomicU64::new(0),
            renders_completed: AtomicU64::new(0),
        }
    }
    
    /// Reset all counters
    fn reset(&self) {
        self.frames_started.store(0, Ordering::Relaxed);
        self.frames_completed.store(0, Ordering::Relaxed);
        self.updates_started.store(0, Ordering::Relaxed);
        self.updates_completed.store(0, Ordering::Relaxed);
        self.renders_started.store(0, Ordering::Relaxed);
        self.renders_completed.store(0, Ordering::Relaxed);
    }
}

/// Monitor configuration
#[derive(Debug, Clone)]
struct MonitorConfig {
    /// Maximum number of timing samples to keep
    max_samples: usize,
    /// Enable detailed memory tracking
    detailed_memory_tracking: bool,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            max_samples: 120, // 2 seconds at 60fps
            detailed_memory_tracking: true,
        }
    }
}

/// Frame timer for RAII timing
pub struct FrameTimer {
    start_time: Instant,
    monitor: *mut PerformanceMonitor,
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        let duration = self.start_time.elapsed();
        // Safety: monitor pointer is valid during timer lifetime
        unsafe {
            (*self.monitor).record_frame_complete();
        }
    }
}

/// Update timer for RAII timing
pub struct UpdateTimer {
    start_time: Instant,
    monitor: *mut PerformanceMonitor,
}

impl Drop for UpdateTimer {
    fn drop(&mut self) {
        let duration = self.start_time.elapsed();
        // Safety: monitor pointer is valid during timer lifetime
        unsafe {
            (*self.monitor).record_update_complete(duration);
        }
    }
}

/// Render timer for RAII timing
pub struct RenderTimer {
    start_time: Instant,
    monitor: *mut PerformanceMonitor,
}

impl Drop for RenderTimer {
    fn drop(&mut self) {
        let duration = self.start_time.elapsed();
        // Safety: monitor pointer is valid during timer lifetime
        unsafe {
            (*self.monitor).record_render_complete(duration);
        }
    }
}

unsafe impl Send for FrameTimer {}
unsafe impl Send for UpdateTimer {}
unsafe impl Send for RenderTimer {}

/// Performance statistics
#[derive(Debug, Clone)]
pub struct PerformanceStats {
    /// Average frame time
    pub average_frame_time: Duration,
    /// Average update time
    pub average_update_time: Duration,
    /// Average render time
    pub average_render_time: Duration,
    /// Current frames per second
    pub current_fps: f64,
    /// Current memory usage in bytes
    pub memory_usage: usize,
    /// Peak memory usage in bytes
    pub peak_memory_usage: usize,
    /// Total frame count
    pub frame_count: u64,
    /// Number of dropped frames
    pub dropped_frames: u64,
    /// Overall performance grade
    pub performance_grade: PerformanceGrade,
}

/// Performance grade levels
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerformanceGrade {
    Excellent, // 60+ FPS, consistent timing
    Good,      // 30+ FPS, mostly stable
    Fair,      // 15+ FPS, some issues
    Poor,      // <15 FPS, major issues
}

/// Performance recommendations
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PerformanceRecommendation {
    /// Reduce computational complexity
    ReduceComplexity,
    /// Optimize update cycle
    OptimizeUpdate,
    /// Optimize render cycle
    OptimizeRender,
    /// Reduce memory usage
    ReduceMemoryUsage,
    /// Enable shader caching
    EnableShaderCaching,
    /// Use lower resolution
    ReduceResolution,
}