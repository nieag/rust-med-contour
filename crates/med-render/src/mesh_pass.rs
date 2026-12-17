use std::collections::HashMap;

use glam::Vec3;
use wgpu::util::DeviceExt;

use med_core::{Result, VolumeGeometry};
use med_roi::{RoiSet, SdfDebugBoxKind, SdfDebugSnapshot};

use crate::context::GpuContext;
use crate::renderer::ViewState;

pub struct MeshFrame<'a> {
    pub vp_rect: [u32; 4],
    pub geom: &'a VolumeGeometry,
    pub view_state: &'a ViewState,
}

#[derive(Debug)]
struct CachedMeshGpu {
    generation: u64,
    color: [u8; 4],
    translucent: bool,
    buffers: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
}

#[derive(Debug)]
pub struct MeshPass {
    mesh_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    uniform_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    roi_buffers: HashMap<u32, CachedMeshGpu>,
    pub gpu_hits: usize,
    pub gpu_misses: usize,
}

impl MeshPass {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mesh.wgsl").into()),
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh-pipeline-layout"),
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });

        let vbuf_layout = wgpu::VertexBufferLayout {
            array_stride: 40,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };

        let depth_state = Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::Less,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });

        let mesh_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh-tri-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: std::slice::from_ref(&vbuf_layout),
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: depth_state.clone(),
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh-line-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[vbuf_layout],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: depth_state,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh-ubuf"),
            size: 96,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh-bg"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        Self {
            mesh_pipeline,
            line_pipeline,
            uniform_buf,
            bind_group,
            roi_buffers: HashMap::new(),
            gpu_hits: 0,
            gpu_misses: 0,
        }
    }

    pub fn reset_stats(&mut self) {
        self.gpu_hits = 0;
        self.gpu_misses = 0;
    }

    pub fn render_into(
        &mut self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        frame: &MeshFrame<'_>,
        rois: &mut RoiSet,
    ) -> Result<()> {
        let [vp_x, vp_y, vp_w, vp_h] = frame.vp_rect;
        if vp_w == 0 || vp_h == 0 {
            return Ok(());
        }

        let device = &ctx.device;
        let queue = &ctx.queue;
        let geom = frame.geom;
        let vs = frame.view_state;
        let center_arr = geom.center_lps();
        let center = Vec3::new(
            center_arr[0] as f32,
            center_arr[1] as f32,
            center_arr[2] as f32,
        );
        let pitch_c = vs.camera_pitch.clamp(-1.45, 1.45);
        let dist = vs.camera_distance.max(60.0);
        let eye = center
            + Vec3::new(
                dist * pitch_c.cos() * vs.camera_yaw.sin(),
                -dist * pitch_c.cos() * vs.camera_yaw.cos(),
                dist * pitch_c.sin(),
            );
        let view = glam::camera::rh::view::look_at_mat4(eye, center, Vec3::Z);
        let proj = glam::camera::rh::proj::directx::perspective(
            40.0_f32.to_radians(),
            (vp_w as f32) / (vp_h.max(1) as f32),
            2.0,
            2500.0,
        );
        let mvp = proj * view;
        let light_dir = (eye - center + Vec3::new(0.4, -0.3, 0.8) * 100.0).normalize_or_zero();

        let mut uniforms = [0.0_f32; 24];
        uniforms[0..16].copy_from_slice(&mvp.to_cols_array());
        uniforms[16..20].copy_from_slice(&[light_dir.x, light_dir.y, light_dir.z, 0.0]);
        uniforms[20..24].copy_from_slice(&[eye.x, eye.y, eye.z, 1.0]);
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::cast_slice(&uniforms));

        self.roi_buffers
            .retain(|id, _| rois.rois.iter().any(|r| r.id.0 == *id));

        let mesh_alpha = if vs.show_sdf_debug { 0.50 } else { 0.96 };
        for roi in &mut rois.rois {
            if !roi.metadata.visible {
                continue;
            }
            let cached = self.roi_buffers.get(&roi.id.0).is_some_and(|entry| {
                entry.generation == roi.generation
                    && entry.color == roi.metadata.color
                    && entry.translucent == vs.show_sdf_debug
            });
            if cached {
                self.gpu_hits += 1;
                continue;
            }
            self.gpu_misses += 1;
            let color = roi.metadata.color;
            let c = [
                color[0] as f32 / 255.0,
                color[1] as f32 / 255.0,
                color[2] as f32 / 255.0,
                mesh_alpha,
            ];
            let generation = roi.generation;
            let roi_id = roi.id.0;
            let mesh = roi.ensure_mesh(geom)?;
            let buffers = if mesh.is_empty() {
                None
            } else {
                let mut tri_verts = Vec::with_capacity(mesh.positions.len());
                for (pos, norm) in mesh.positions.iter().zip(mesh.normals.iter()) {
                    tri_verts.push([
                        pos[0], pos[1], pos[2], norm[0], norm[1], norm[2], c[0], c[1], c[2], c[3],
                    ]);
                }
                let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("mesh-tri-vbuf"),
                    contents: bytemuck::cast_slice(&tri_verts),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("mesh-tri-ibuf"),
                    contents: bytemuck::cast_slice(&mesh.indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                Some((vbuf, ibuf, mesh.indices.len() as u32))
            };
            self.roi_buffers.insert(
                roi_id,
                CachedMeshGpu {
                    generation,
                    color,
                    translucent: vs.show_sdf_debug,
                    buffers,
                },
            );
        }

        let mut back_lines =
            build_bbox_and_crosshair_lines(geom, vs.crosshair_ijk, vs.show_crosshair);
        let mut front_lines: Vec<[f32; 10]> = Vec::new();
        if vs.show_sdf_debug {
            for roi in &mut rois.rois {
                if !roi.metadata.visible {
                    continue;
                }
                let snap: SdfDebugSnapshot = roi.ensure_sdf_debug_snapshot(geom)?;
                append_sdf_debug_lines(&snap, &mut back_lines, &mut front_lines);
            }
        }
        let back_vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh-back-line-vbuf"),
            contents: bytemuck::cast_slice(&back_lines),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let front_vbuf = if front_lines.is_empty() {
            None
        } else {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("mesh-front-line-vbuf"),
                    contents: bytemuck::cast_slice(&front_lines),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            )
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh-render-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        pass.set_viewport(vp_x as f32, vp_y as f32, vp_w as f32, vp_h as f32, 0.0, 1.0);
        pass.set_scissor_rect(vp_x, vp_y, vp_w, vp_h);
        pass.set_bind_group(0, &self.bind_group, &[]);

        pass.set_pipeline(&self.line_pipeline);
        pass.set_vertex_buffer(0, back_vbuf.slice(..));
        pass.draw(0..back_lines.len() as u32, 0..1);

        pass.set_pipeline(&self.mesh_pipeline);
        for roi in &rois.rois {
            if !roi.metadata.visible {
                continue;
            }
            if let Some(entry) = self.roi_buffers.get(&roi.id.0)
                && let Some((ref vbuf, ref ibuf, count)) = entry.buffers
            {
                pass.set_vertex_buffer(0, vbuf.slice(..));
                pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..count, 0, 0..1);
            }
        }

        if let Some(ref fvbuf) = front_vbuf {
            pass.set_pipeline(&self.line_pipeline);
            pass.set_vertex_buffer(0, fvbuf.slice(..));
            pass.draw(0..front_lines.len() as u32, 0..1);
        }

        Ok(())
    }
}

fn push_wire_box(
    verts: &mut Vec<[f32; 10]>,
    bmin: [f32; 3],
    bmax: [f32; 3],
    col: [f32; 4],
) {
    let [x0, y0, z0] = bmin;
    let [x1, y1, z1] = bmax;
    let corners = [
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y1, z0],
        [x0, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
    ];
    let edges = [
        (0, 1),
        (1, 2),
        (2, 3),
        (3, 0),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    for (a, b) in edges {
        let pa = corners[a];
        let pb = corners[b];
        verts.push([
            pa[0], pa[1], pa[2], 0.0, 0.0, 0.0, col[0], col[1], col[2], col[3],
        ]);
        verts.push([
            pb[0], pb[1], pb[2], 0.0, 0.0, 0.0, col[0], col[1], col[2], col[3],
        ]);
    }
}

fn append_sdf_debug_lines(
    snap: &SdfDebugSnapshot,
    back_lines: &mut Vec<[f32; 10]>,
    front_lines: &mut Vec<[f32; 10]>,
) {
    for b in &snap.boxes {
        match b.kind {
            SdfDebugBoxKind::SolidInside => {
                push_wire_box(back_lines, b.min_lps, b.max_lps, [0.15, 0.45, 0.85, 0.32]);
            }
            SdfDebugBoxKind::MacroTile => {
                push_wire_box(front_lines, b.min_lps, b.max_lps, [0.45, 0.55, 0.68, 0.22]);
            }
            SdfDebugBoxKind::NarrowBandL0 => {
                push_wire_box(front_lines, b.min_lps, b.max_lps, [0.22, 0.74, 0.97, 0.55]);
            }
            SdfDebugBoxKind::NarrowBandL1 => {
                push_wire_box(front_lines, b.min_lps, b.max_lps, [0.65, 0.55, 0.98, 0.68]);
            }
            SdfDebugBoxKind::NarrowBandL2 => {
                push_wire_box(front_lines, b.min_lps, b.max_lps, [0.98, 0.75, 0.14, 0.88]);
            }
            SdfDebugBoxKind::DirtyRecent => {
                push_wire_box(front_lines, b.min_lps, b.max_lps, [1.0, 0.42, 0.18, 0.96]);
            }
        }
    }

    for n in &snap.normals {
        let col = if n.is_qef_sharp {
            [1.0, 0.82, 0.18, 0.95]
        } else {
            [0.20, 0.88, 0.65, 0.72]
        };
        let o = n.origin_lps;
        let t = n.tip_lps;
        let dx = t[0] - o[0];
        let dy = t[1] - o[1];
        let dz = t[2] - o[2];
        front_lines.push([
            o[0] + dx * 0.06,
            o[1] + dy * 0.06,
            o[2] + dz * 0.06,
            0.0,
            0.0,
            0.0,
            col[0],
            col[1],
            col[2],
            col[3],
        ]);
        front_lines.push([
            t[0], t[1], t[2], 0.0, 0.0, 0.0, col[0], col[1], col[2], col[3],
        ]);
    }
}

fn build_bbox_and_crosshair_lines(
    geom: &VolumeGeometry,
    crosshair_ijk: [usize; 3],
    show_crosshair: bool,
) -> Vec<[f32; 10]> {
    let (bmin, bmax) = geom.bounding_box_lps();
    let mut verts = Vec::with_capacity(32);
    push_wire_box(
        &mut verts,
        [bmin[0] as f32, bmin[1] as f32, bmin[2] as f32],
        [bmax[0] as f32, bmax[1] as f32, bmax[2] as f32],
        [0.22, 0.30, 0.40, 0.55],
    );

    if show_crosshair {
        let ch = geom.ijk_to_lps([
            crosshair_ijk[0] as f64,
            crosshair_ijk[1] as f64,
            crosshair_ijk[2] as f64,
        ]);
        let cx = ch[0] as f32;
        let cy = ch[1] as f32;
        let cz = ch[2] as f32;
        let col = [0.18, 0.83, 0.75, 0.50];
        let r = 18.0_f32;
        for (a, b) in [
            ([cx - r, cy, cz], [cx + r, cy, cz]),
            ([cx, cy - r, cz], [cx, cy + r, cz]),
            ([cx, cy, cz - r], [cx, cy, cz + r]),
        ] {
            verts.push([
                a[0], a[1], a[2], 0.0, 0.0, 0.0, col[0], col[1], col[2], col[3],
            ]);
            verts.push([
                b[0], b[1], b[2], 0.0, 0.0, 0.0, col[0], col[1], col[2], col[3],
            ]);
        }
    }
    verts
}
