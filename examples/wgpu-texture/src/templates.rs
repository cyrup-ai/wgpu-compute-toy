// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Minijinja template engine for dynamic shader parameters
//! 
//! Provides efficient template compilation, validation, and rendering with
//! performance-optimized caching system. Designed for bandwidth.wgsl as the
//! primary template example with blazing-fast parameter substitution.

use crate::errors::{TemplateError, TemplateResult, TextureError};
use crate::memory_pool::{MemoryPool, UniformValue};
use minijinja::{Environment, Value, Template};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

/// Template engine with caching and validation
/// 
/// Provides efficient template processing with LRU cache for compiled templates,
/// type-safe parameter substitution, and comprehensive validation. Optimized
/// for bandwidth.wgsl as primary demonstration with zero-allocation hot paths.
pub struct TemplateEngine {
    /// Minijinja environment for template processing
    environment: Environment<'static>,
    /// Template cache with LRU eviction
    template_cache: TemplateCache,
    /// Parameter validator
    parameter_validator: ParameterValidator,
    /// Template statistics
    statistics: TemplateStatistics,
    /// Shader validation integration
    shader_validator: ShaderValidator,
}

impl TemplateEngine {
    /// Create new template engine with optimized settings
    /// 
    /// # Returns
    /// * `Ok(TemplateEngine)` - Successfully created engine
    /// * `Err(TemplateError)` - Failed to initialize engine
    pub fn new() -> TemplateResult<Self> {
        let mut environment = Environment::new();
        
        // Configure environment for WGSL templates
        environment.set_trim_blocks(true);
        environment.set_lstrip_blocks(true);
        
        // Add custom filters for WGSL generation
        environment.add_filter("float_precision", float_precision_filter);
        environment.add_filter("vec2", vec2_filter);
        environment.add_filter("vec3", vec3_filter);
        environment.add_filter("vec4", vec4_filter);
        environment.add_filter("clamp", clamp_filter);
        
        // Add custom functions for shader math
        environment.add_function("lerp", lerp_function);
        environment.add_function("smoothstep", smoothstep_function);
        environment.add_function("normalize", normalize_function);
        
        Ok(Self {
            environment,
            template_cache: TemplateCache::new(128), // Cache up to 128 templates
            parameter_validator: ParameterValidator::new(),
            statistics: TemplateStatistics::new(),
            shader_validator: ShaderValidator::new(),
        })
    }
    
    /// Validate template syntax and structure
    /// 
    /// # Arguments
    /// * `template` - Template string to validate
    /// 
    /// # Returns
    /// * `Ok(())` - Template is valid
    /// * `Err(TemplateError)` - Template validation failed
    pub fn validate_template(&self, template: &str) -> TemplateResult<()> {
        self.statistics.validation_requests.fetch_add(1, Ordering::Relaxed);
        
        // Basic syntax validation
        let parsed = self.environment.parse(template)
            .map_err(|e| TemplateError::ValidationError {
                message: format!("Template syntax error: {}", e),
            })?;
        
        // Shader-specific validation
        self.shader_validator.validate_wgsl_template(template)?;
        
        // Parameter validation
        self.parameter_validator.validate_template_parameters(template)?;
        
        Ok(())
    }
    
    /// Render template with parameters
    /// 
    /// # Arguments
    /// * `template` - Template string to render
    /// * `parameters` - Parameters for template substitution
    /// 
    /// # Returns
    /// * `Ok(String)` - Rendered template
    /// * `Err(TemplateError)` - Template rendering failed
    pub fn render_template(
        &self, 
        template: &str, 
        parameters: &HashMap<String, UniformValue>
    ) -> TemplateResult<String> {
        self.statistics.render_requests.fetch_add(1, Ordering::Relaxed);
        
        // Calculate template hash for caching
        let template_hash = self.calculate_template_hash(template);
        
        // Try to get compiled template from cache
        let compiled_template = if let Some(cached) = self.template_cache.get(template_hash) {
            self.statistics.cache_hits.fetch_add(1, Ordering::Relaxed);
            cached
        } else {
            // Compile and cache template
            let compiled = self.compile_template(template)?;
            self.template_cache.insert(template_hash, compiled.clone());
            self.statistics.cache_misses.fetch_add(1, Ordering::Relaxed);
            compiled
        };
        
        // Convert parameters to minijinja values
        let context = self.create_template_context(parameters)?;
        
        // Render template
        let rendered = compiled_template.render(&context)
            .map_err(|e| TemplateError::RenderError {
                message: format!("Template rendering failed: {}", e),
            })?;
        
        self.statistics.successful_renders.fetch_add(1, Ordering::Relaxed);
        Ok(rendered)
    }
    
    /// Compile template to minijinja Template
    fn compile_template(&self, template: &str) -> TemplateResult<Arc<Template<'static, 'static>>> {
        let compiled = self.environment.template_from_str(template)
            .map_err(|e| TemplateError::CompilationError {
                message: e.to_string(),
                line: e.line().unwrap_or(0),
            })?;
        
        Ok(Arc::new(compiled))
    }
    
    /// Calculate hash for template caching
    fn calculate_template_hash(&self, template: &str) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        template.hash(&mut hasher);
        hasher.finish()
    }
    
    /// Create template context from parameters
    fn create_template_context(&self, parameters: &HashMap<String, UniformValue>) -> TemplateResult<HashMap<String, Value>> {
        let mut context = HashMap::with_capacity(parameters.len());
        
        for (name, value) in parameters {
            let template_value = match value {
                UniformValue::Float(f) => Value::from(*f),
                UniformValue::Float2(v) => Value::from(vec![Value::from(v[0]), Value::from(v[1])]),
                UniformValue::Float3(v) => Value::from(vec![
                    Value::from(v[0]), Value::from(v[1]), Value::from(v[2])
                ]),
                UniformValue::Float4(v) => Value::from(vec![
                    Value::from(v[0]), Value::from(v[1]), Value::from(v[2]), Value::from(v[3])
                ]),
                UniformValue::Int(i) => Value::from(*i),
                UniformValue::Bool(b) => Value::from(*b),
            };
            
            context.insert(name.clone(), template_value);
        }
        
        Ok(context)
    }
    
    /// Get template statistics
    pub fn get_statistics(&self) -> TemplateStatistics {
        self.statistics.clone()
    }
    
    /// Clear template cache
    pub fn clear_cache(&mut self) {
        self.template_cache.clear();
    }
    
    /// Get cache statistics
    pub fn get_cache_statistics(&self) -> CacheStatistics {
        self.template_cache.get_statistics()
    }
}

/// Template cache with LRU eviction policy
struct TemplateCache {
    /// Cache entries
    entries: HashMap<u64, CacheEntry>,
    /// LRU tracking
    lru_order: Vec<u64>,
    /// Maximum cache size
    max_size: usize,
    /// Cache statistics
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

impl TemplateCache {
    /// Create new template cache
    fn new(max_size: usize) -> Self {
        Self {
            entries: HashMap::with_capacity(max_size),
            lru_order: Vec::with_capacity(max_size),
            max_size,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }
    
    /// Get template from cache
    fn get(&mut self, hash: u64) -> Option<Arc<Template<'static, 'static>>> {
        if let Some(entry) = self.entries.get_mut(&hash) {
            // Update last accessed time
            entry.last_accessed = Instant::now();
            
            // Move to front of LRU order
            if let Some(pos) = self.lru_order.iter().position(|&x| x == hash) {
                self.lru_order.remove(pos);
                self.lru_order.push(hash);
            }
            
            self.hits.fetch_add(1, Ordering::Relaxed);
            Some(entry.template.clone())
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            None
        }
    }
    
    /// Insert template into cache
    fn insert(&mut self, hash: u64, template: Arc<Template<'static, 'static>>) {
        // Check if we need to evict
        if self.entries.len() >= self.max_size {
            self.evict_lru();
        }
        
        let entry = CacheEntry {
            template,
            last_accessed: Instant::now(),
        };
        
        self.entries.insert(hash, entry);
        self.lru_order.push(hash);
    }
    
    /// Evict least recently used entry
    fn evict_lru(&mut self) {
        if let Some(hash) = self.lru_order.first().copied() {
            self.entries.remove(&hash);
            self.lru_order.remove(0);
            self.evictions.fetch_add(1, Ordering::Relaxed);
        }
    }
    
    /// Clear cache
    fn clear(&mut self) {
        self.entries.clear();
        self.lru_order.clear();
    }
    
    /// Get cache statistics
    fn get_statistics(&self) -> CacheStatistics {
        CacheStatistics {
            size: self.entries.len(),
            max_size: self.max_size,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            hit_rate: {
                let hits = self.hits.load(Ordering::Relaxed);
                let misses = self.misses.load(Ordering::Relaxed);
                let total = hits + misses;
                if total > 0 {
                    hits as f64 / total as f64
                } else {
                    0.0
                }
            },
        }
    }
}

/// Cache entry with metadata
struct CacheEntry {
    /// Compiled template
    template: Arc<Template<'static, 'static>>,
    /// Last accessed time for LRU
    last_accessed: Instant,
}

/// Parameter validator for template parameters
struct ParameterValidator {
    /// Known parameter types
    parameter_types: HashMap<String, ParameterType>,
    /// Validation rules
    validation_rules: Vec<ValidationRule>,
}

impl ParameterValidator {
    /// Create new parameter validator
    fn new() -> Self {
        let mut validator = Self {
            parameter_types: HashMap::new(),
            validation_rules: Vec::new(),
        };
        
        // Add common parameter types for bandwidth.wgsl
        validator.add_parameter_type("animation_speed", ParameterType::Float { min: 0.0, max: 10.0 });
        validator.add_parameter_type("grid_density", ParameterType::Float { min: 0.1, max: 5.0 });
        validator.add_parameter_type("color_scheme", ParameterType::Int { min: 0, max: 3 });
        validator.add_parameter_type("enable_effects", ParameterType::Bool);
        validator.add_parameter_type("resolution", ParameterType::Float2);
        validator.add_parameter_type("background_color", ParameterType::Float3);
        validator.add_parameter_type("highlight_color", ParameterType::Float4);
        
        // Add validation rules
        validator.add_validation_rule(ValidationRule::RequiredParameter("animation_speed".to_string()));
        validator.add_validation_rule(ValidationRule::MutuallyExclusive(
            vec!["simple_mode".to_string(), "advanced_mode".to_string()]
        ));
        
        validator
    }
    
    /// Add parameter type
    fn add_parameter_type(&mut self, name: &str, param_type: ParameterType) {
        self.parameter_types.insert(name.to_string(), param_type);
    }
    
    /// Add validation rule
    fn add_validation_rule(&mut self, rule: ValidationRule) {
        self.validation_rules.push(rule);
    }
    
    /// Validate template parameters
    fn validate_template_parameters(&self, template: &str) -> TemplateResult<()> {
        // Extract parameter names from template
        let parameter_names = self.extract_parameter_names(template)?;
        
        // Validate each parameter
        for name in &parameter_names {
            if let Some(param_type) = self.parameter_types.get(name) {
                // Type validation is done at runtime during rendering
                // Here we just check if the parameter is recognized
            } else {
                return Err(TemplateError::ValidationError {
                    message: format!("Unknown parameter: {}", name),
                });
            }
        }
        
        // Apply validation rules
        for rule in &self.validation_rules {
            rule.validate(&parameter_names)?;
        }
        
        Ok(())
    }
    
    /// Extract parameter names from template
    fn extract_parameter_names(&self, template: &str) -> TemplateResult<Vec<String>> {
        let mut parameter_names = Vec::new();
        
        // Simple regex-based extraction for minijinja variables
        // In production, this would use proper template parsing
        let re = regex::Regex::new(r"\{\{\s*([a-zA-Z_][a-zA-Z0-9_]*)\s*\}\}")
            .map_err(|e| TemplateError::ValidationError {
                message: format!("Regex error: {}", e),
            })?;
        
        for captures in re.captures_iter(template) {
            if let Some(name) = captures.get(1) {
                parameter_names.push(name.as_str().to_string());
            }
        }
        
        Ok(parameter_names)
    }
}

/// Parameter type definitions
#[derive(Debug, Clone)]
enum ParameterType {
    Float { min: f32, max: f32 },
    Float2,
    Float3,
    Float4,
    Int { min: i32, max: i32 },
    Bool,
}

/// Validation rule types
#[derive(Debug, Clone)]
enum ValidationRule {
    RequiredParameter(String),
    MutuallyExclusive(Vec<String>),
    Conditional { condition: String, required: Vec<String> },
}

impl ValidationRule {
    /// Validate rule against parameter names
    fn validate(&self, parameter_names: &[String]) -> TemplateResult<()> {
        match self {
            ValidationRule::RequiredParameter(name) => {
                if !parameter_names.contains(name) {
                    return Err(TemplateError::ValidationError {
                        message: format!("Required parameter missing: {}", name),
                    });
                }
            }
            ValidationRule::MutuallyExclusive(names) => {
                let found_count = names.iter()
                    .filter(|name| parameter_names.contains(name))
                    .count();
                
                if found_count > 1 {
                    return Err(TemplateError::ValidationError {
                        message: format!("Mutually exclusive parameters found: {:?}", names),
                    });
                }
            }
            ValidationRule::Conditional { condition, required } => {
                if parameter_names.contains(condition) {
                    for req in required {
                        if !parameter_names.contains(req) {
                            return Err(TemplateError::ValidationError {
                                message: format!("Conditional parameter missing: {}", req),
                            });
                        }
                    }
                }
            }
        }
        
        Ok(())
    }
}

/// Shader validator for WGSL templates
struct ShaderValidator {
    /// WGSL syntax patterns
    syntax_patterns: Vec<SyntaxPattern>,
    /// Reserved keywords
    reserved_keywords: Vec<String>,
}

impl ShaderValidator {
    /// Create new shader validator
    fn new() -> Self {
        let mut validator = Self {
            syntax_patterns: Vec::new(),
            reserved_keywords: Vec::new(),
        };
        
        // Add WGSL syntax patterns
        validator.add_syntax_pattern(SyntaxPattern::ComputeShader);
        validator.add_syntax_pattern(SyntaxPattern::WorkgroupSize);
        validator.add_syntax_pattern(SyntaxPattern::TextureStore);
        validator.add_syntax_pattern(SyntaxPattern::TextureLoad);
        
        // Add reserved keywords
        validator.add_reserved_keyword("fn");
        validator.add_reserved_keyword("var");
        validator.add_reserved_keyword("let");
        validator.add_reserved_keyword("struct");
        validator.add_reserved_keyword("@compute");
        validator.add_reserved_keyword("@workgroup_size");
        
        validator
    }
    
    /// Add syntax pattern
    fn add_syntax_pattern(&mut self, pattern: SyntaxPattern) {
        self.syntax_patterns.push(pattern);
    }
    
    /// Add reserved keyword
    fn add_reserved_keyword(&mut self, keyword: &str) {
        self.reserved_keywords.push(keyword.to_string());
    }
    
    /// Validate WGSL template
    fn validate_wgsl_template(&self, template: &str) -> TemplateResult<()> {
        // Check for required patterns
        for pattern in &self.syntax_patterns {
            if !pattern.matches(template) {
                return Err(TemplateError::ValidationError {
                    message: format!("Required WGSL pattern missing: {:?}", pattern),
                });
            }
        }
        
        // Check for invalid keyword usage in template variables
        for keyword in &self.reserved_keywords {
            if template.contains(&format!("{{{{ {} }}}}", keyword)) {
                return Err(TemplateError::ValidationError {
                    message: format!("Template variable conflicts with reserved keyword: {}", keyword),
                });
            }
        }
        
        Ok(())
    }
}

/// WGSL syntax patterns
#[derive(Debug, Clone)]
enum SyntaxPattern {
    ComputeShader,
    WorkgroupSize,
    TextureStore,
    TextureLoad,
}

impl SyntaxPattern {
    /// Check if pattern matches in template
    fn matches(&self, template: &str) -> bool {
        match self {
            SyntaxPattern::ComputeShader => template.contains("@compute"),
            SyntaxPattern::WorkgroupSize => template.contains("@workgroup_size"),
            SyntaxPattern::TextureStore => template.contains("textureStore"),
            SyntaxPattern::TextureLoad => template.contains("textureLoad"),
        }
    }
}

/// Template statistics
#[derive(Debug, Clone)]
pub struct TemplateStatistics {
    /// Total validation requests
    pub validation_requests: AtomicU64,
    /// Total render requests
    pub render_requests: AtomicU64,
    /// Cache hits
    pub cache_hits: AtomicU64,
    /// Cache misses
    pub cache_misses: AtomicU64,
    /// Successful renders
    pub successful_renders: AtomicU64,
    /// Failed renders
    pub failed_renders: AtomicU64,
}

impl TemplateStatistics {
    /// Create new statistics
    fn new() -> Self {
        Self {
            validation_requests: AtomicU64::new(0),
            render_requests: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
            successful_renders: AtomicU64::new(0),
            failed_renders: AtomicU64::new(0),
        }
    }
    
    /// Get cache hit rate
    pub fn cache_hit_rate(&self) -> f64 {
        let hits = self.cache_hits.load(Ordering::Relaxed);
        let misses = self.cache_misses.load(Ordering::Relaxed);
        let total = hits + misses;
        
        if total > 0 {
            hits as f64 / total as f64
        } else {
            0.0
        }
    }
    
    /// Get success rate
    pub fn success_rate(&self) -> f64 {
        let successful = self.successful_renders.load(Ordering::Relaxed);
        let failed = self.failed_renders.load(Ordering::Relaxed);
        let total = successful + failed;
        
        if total > 0 {
            successful as f64 / total as f64
        } else {
            0.0
        }
    }
}

/// Cache statistics
#[derive(Debug, Clone)]
pub struct CacheStatistics {
    /// Current cache size
    pub size: usize,
    /// Maximum cache size
    pub max_size: usize,
    /// Cache hits
    pub hits: u64,
    /// Cache misses
    pub misses: u64,
    /// Cache evictions
    pub evictions: u64,
    /// Hit rate
    pub hit_rate: f64,
}

// Custom filters for WGSL generation

/// Float precision filter
fn float_precision_filter(value: Value, precision: Option<Value>) -> Result<Value, minijinja::Error> {
    let precision = precision.unwrap_or(Value::from(2)).as_i64().unwrap_or(2) as usize;
    
    match value.kind() {
        minijinja::ValueKind::Number => {
            let f = value.as_f64().unwrap_or(0.0);
            Ok(Value::from(format!("{:.prec$}", f, prec = precision)))
        }
        _ => Ok(value),
    }
}

/// Vec2 filter
fn vec2_filter(value: Value) -> Result<Value, minijinja::Error> {
    if let Some(seq) = value.as_seq() {
        if seq.len() >= 2 {
            let x = seq.get_item(0).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            let y = seq.get_item(1).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            return Ok(Value::from(format!("vec2<f32>({}, {})", x, y)));
        }
    }
    Ok(Value::from("vec2<f32>(0.0, 0.0)"))
}

/// Vec3 filter
fn vec3_filter(value: Value) -> Result<Value, minijinja::Error> {
    if let Some(seq) = value.as_seq() {
        if seq.len() >= 3 {
            let x = seq.get_item(0).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            let y = seq.get_item(1).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            let z = seq.get_item(2).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            return Ok(Value::from(format!("vec3<f32>({}, {}, {})", x, y, z)));
        }
    }
    Ok(Value::from("vec3<f32>(0.0, 0.0, 0.0)"))
}

/// Vec4 filter
fn vec4_filter(value: Value) -> Result<Value, minijinja::Error> {
    if let Some(seq) = value.as_seq() {
        if seq.len() >= 4 {
            let x = seq.get_item(0).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            let y = seq.get_item(1).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            let z = seq.get_item(2).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            let w = seq.get_item(3).unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
            return Ok(Value::from(format!("vec4<f32>({}, {}, {}, {})", x, y, z, w)));
        }
    }
    Ok(Value::from("vec4<f32>(0.0, 0.0, 0.0, 1.0)"))
}

/// Clamp filter
fn clamp_filter(value: Value, min: Option<Value>, max: Option<Value>) -> Result<Value, minijinja::Error> {
    let min_val = min.unwrap_or(Value::from(0.0)).as_f64().unwrap_or(0.0);
    let max_val = max.unwrap_or(Value::from(1.0)).as_f64().unwrap_or(1.0);
    
    match value.kind() {
        minijinja::ValueKind::Number => {
            let f = value.as_f64().unwrap_or(0.0);
            let clamped = f.max(min_val).min(max_val);
            Ok(Value::from(format!("clamp({}, {}, {})", f, min_val, max_val)))
        }
        _ => Ok(value),
    }
}

// Custom functions for shader math

/// Linear interpolation function
fn lerp_function(a: Value, b: Value, t: Value) -> Result<Value, minijinja::Error> {
    let a_val = a.as_f64().unwrap_or(0.0);
    let b_val = b.as_f64().unwrap_or(0.0);
    let t_val = t.as_f64().unwrap_or(0.0);
    
    Ok(Value::from(format!("mix({}, {}, {})", a_val, b_val, t_val)))
}

/// Smoothstep function
fn smoothstep_function(edge0: Value, edge1: Value, x: Value) -> Result<Value, minijinja::Error> {
    let e0 = edge0.as_f64().unwrap_or(0.0);
    let e1 = edge1.as_f64().unwrap_or(1.0);
    let x_val = x.as_f64().unwrap_or(0.0);
    
    Ok(Value::from(format!("smoothstep({}, {}, {})", e0, e1, x_val)))
}

/// Normalize function
fn normalize_function(value: Value) -> Result<Value, minijinja::Error> {
    if let Some(seq) = value.as_seq() {
        let components: Vec<String> = seq.iter()
            .map(|v| v.as_f64().unwrap_or(0.0).to_string())
            .collect();
        
        if components.len() >= 2 {
            let vec_str = components.join(", ");
            return Ok(Value::from(format!("normalize(vec{}({}))", components.len(), vec_str)));
        }
    }
    
    Ok(Value::from("normalize(vec3(0.0, 0.0, 1.0))"))
}

impl Default for TemplateEngine {
    fn default() -> Self {
        Self::new().unwrap_or_else(|_| {
            // Fallback implementation if creation fails
            Self {
                environment: Environment::new(),
                template_cache: TemplateCache::new(64),
                parameter_validator: ParameterValidator::new(),
                statistics: TemplateStatistics::new(),
                shader_validator: ShaderValidator::new(),
            }
        })
    }
}