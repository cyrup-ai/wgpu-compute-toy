use dioxus_native::{CustomPaintCtx, CustomPaintSource, DeviceHandle, TextureHandle};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::collections::HashMap;
use std::sync::Arc;
use wgpu::Instance;

/// Messages for controlling the compute shader
#[derive(Debug)]
pub enum ComputeShaderMessage {
    LoadShader(String),
    SetParam(String, f32),
    SetMousePos(f32, f32),
    SetMouseClick(bool),
}

/// Paint source that renders compute shaders using wgpu-compute-toy
pub struct ComputeShaderPaintSource {
    state: ComputeShaderState,
    tx: Sender<ComputeShaderMessage>,
    rx: Receiver<ComputeShaderMessage>,
    current_shader: Option<String>,
    shader_params: HashMap<String, f32>,
    mouse_pos: (f32, f32),
    mouse_click: bool,
}

enum ComputeShaderState {
    Active(Box<ActiveComputeShaderRenderer>),
    Suspended,
}

#[derive(Clone)]
struct TextureAndHandle {
    texture: wgpu::Texture,
    handle: TextureHandle,
}

struct ActiveComputeShaderRenderer {
    device: Arc<wgpu::Device>,
    queue: wgpu::Queue,
    compute_pipeline: Option<wgpu::ComputePipeline>,
    bind_group_layout: wgpu::BindGroupLayout,
    bind_group: Option<wgpu::BindGroup>,
    time_buffer: wgpu::Buffer,
    screen_width: u32,
    screen_height: u32,
    displayed_texture: Option<TextureAndHandle>,
    next_texture: Option<TextureAndHandle>,
    frame_count: u32,
    start_time: std::time::Instant,
    last_frame_time: std::time::Instant,
}

impl ComputeShaderPaintSource {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            state: ComputeShaderState::Suspended,
            tx,
            rx,
            current_shader: None,
            shader_params: HashMap::new(),
            mouse_pos: (0.5, 0.5),
            mouse_click: false,
        }
    }

    pub fn sender(&self) -> Sender<ComputeShaderMessage> {
        self.tx.clone()
    }

    fn process_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                ComputeShaderMessage::LoadShader(shader_code) => {
                    self.current_shader = Some(shader_code);
                    if let ComputeShaderState::Active(renderer) = &mut self.state {
                        renderer.load_shader(&self.current_shader.as_ref().unwrap());
                    }
                }
                ComputeShaderMessage::SetParam(name, value) => {
                    self.shader_params.insert(name, value);
                }
                ComputeShaderMessage::SetMousePos(x, y) => {
                    self.mouse_pos = (x, y);
                }
                ComputeShaderMessage::SetMouseClick(click) => {
                    self.mouse_click = click;
                }
            }
        }
    }
}

impl CustomPaintSource for ComputeShaderPaintSource {
    fn resume(&mut self, _instance: &Instance, device_handle: &DeviceHandle) {
        match ActiveComputeShaderRenderer::new(device_handle) {
            Ok(mut active_renderer) => {
                // Apply any pending shader
                if let Some(ref shader) = self.current_shader {
                    active_renderer.load_shader(shader);
                }
                
                self.state = ComputeShaderState::Active(Box::new(active_renderer));
            }
            Err(e) => {
                log::error!("Failed to create ComputeShaderRenderer: {}", e);
            }
        }
    }

    fn suspend(&mut self) {
        self.state = ComputeShaderState::Suspended;
    }

    fn render(
        &mut self,
        ctx: CustomPaintCtx<'_>,
        width: u32,
        height: u32,
        _scale: f64,
    ) -> Option<TextureHandle> {
        if width == 0 || height == 0 {
            return None;
        }

        self.process_messages();

        let ComputeShaderState::Active(renderer) = &mut self.state else {
            return None;
        };

        renderer.render(ctx, width, height, self.mouse_pos, self.mouse_click)
    }
}

impl ActiveComputeShaderRenderer {
    fn new(device_handle: &DeviceHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let device = Arc::new(device_handle.device.clone());
        let queue = device_handle.queue.clone();
        
        // Create bind group layout for compute shader
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Compute Bind Group Layout"),
            entries: &[
                // Time buffer
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // Output texture
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });

        // Create time buffer
        let time_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Time Buffer"),
            size: std::mem::size_of::<TimeUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        
        Ok(Self {
            device,
            queue,
            compute_pipeline: None,
            bind_group_layout,
            bind_group: None,
            time_buffer,
            screen_width: 800,
            screen_height: 600,
            displayed_texture: None,
            next_texture: None,
            frame_count: 0,
            start_time: std::time::Instant::now(),
            last_frame_time: std::time::Instant::now(),
        })
    }
    
    fn load_shader(&mut self, shader_code: &str) {
        // Create a simple shader with the wgpu-compute-toy style bindings
        let full_shader = format!(
            r#"
struct Time {{ frame: u32, elapsed: f32, delta: f32 }}

@group(0) @binding(0) var<uniform> time: Time;
@group(0) @binding(1) var screen: texture_storage_2d<rgba8unorm, write>;

// Type aliases to match the original shader
alias uint = u32;
alias uint2 = vec2<u32>;
alias uint3 = vec3<u32>;
alias float = f32;
alias float2 = vec2<f32>;
alias float3 = vec3<f32>;
alias float4 = vec4<f32>;
alias int2 = vec2<i32>;

{}
"#,
            shader_code
        );

        // Compile shader
        let shader_module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Compute Shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(&full_shader)),
        });

        // Create pipeline layout
        let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Compute Pipeline Layout"),
            bind_group_layouts: &[&self.bind_group_layout],
            push_constant_ranges: &[],
        });

        // Create compute pipeline
        self.compute_pipeline = Some(self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Compute Pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader_module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        }));
    }
    
    fn render(
        &mut self,
        mut ctx: CustomPaintCtx<'_>,
        width: u32,
        height: u32,
        mouse_pos: (f32, f32),
        _mouse_click: bool,
    ) -> Option<TextureHandle> {
        let Some(pipeline) = &self.compute_pipeline else {
            return None;
        };

        // Update timing
        let now = std::time::Instant::now();
        let elapsed = now.duration_since(self.start_time).as_secs_f32();
        let delta = now.duration_since(self.last_frame_time).as_secs_f32();
        self.last_frame_time = now;

        let time_uniforms = TimeUniforms {
            frame: self.frame_count,
            elapsed,
            delta,
            _padding: 0,
        };

        self.queue.write_buffer(
            &self.time_buffer,
            0,
            bytemuck::bytes_of(&time_uniforms),
        );

        // Update screen size
        self.screen_width = width;
        self.screen_height = height;

        // Check if next texture needs to be recreated
        if let Some(next) = &self.next_texture {
            if next.texture.width() != width || next.texture.height() != height {
                ctx.unregister_texture(next.handle);
                self.next_texture = None;
            }
        }

        // Create next texture if needed
        let texture_and_handle = match &self.next_texture {
            Some(next) => next,
            None => {
                let texture = create_display_texture(&self.device, width, height);
                let handle = ctx.register_texture(texture.clone());
                self.next_texture = Some(TextureAndHandle { texture, handle });
                self.next_texture.as_ref().unwrap()
            }
        };

        let next_texture = &texture_and_handle.texture;
        let next_texture_handle = texture_and_handle.handle;

        // Create bind group for this frame
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Compute Bind Group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.time_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &next_texture.create_view(&wgpu::TextureViewDescriptor::default())
                    ),
                },
            ],
        });

        // Run compute shader
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Compute Encoder"),
        });

        {
            let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Compute Pass"),
                timestamp_writes: None,
            });

            compute_pass.set_pipeline(pipeline);
            compute_pass.set_bind_group(0, &bind_group, &[]);
            compute_pass.dispatch_workgroups(
                (width + 15) / 16,
                (height + 15) / 16,
                1,
            );
        }

        self.queue.submit(Some(encoder.finish()));

        // Swap textures
        std::mem::swap(&mut self.next_texture, &mut self.displayed_texture);
        self.frame_count += 1;

        Some(next_texture_handle)
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TimeUniforms {
    frame: u32,
    elapsed: f32,
    delta: f32,
    _padding: u32,
}

fn create_display_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Display Texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}