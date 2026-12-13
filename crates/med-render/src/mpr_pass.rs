use wgpu::util::DeviceExt;

use med_core::{ImageVolume, Result, SlicePlane, VolumeGeometry};
use med_roi::{RepresentationKind, RoiSet, extract_loops_2d, slice_mesh_on_plane};

use crate::context::GpuContext;
use crate::renderer::ViewState;

pub struct MprFrame<'a> {
    pub vp_rect: [u32; 4],
    pub plane: SlicePlane,
    pub view_state: &'a ViewState,
}

struct ContourBuildInput<'a> {
    geom: &'a VolumeGeometry,
    plane: SlicePlane,
    slice_index: usize,
    scale: [f32; 2],
    vp_size: [u32; 2],
}

#[derive(Debug)]
pub struct MprPass {
    mpr_pipeline: wgpu::RenderPipeline,
    mpr_bgl: wgpu::BindGroupLayout,
    contour_pipeline: wgpu::RenderPipeline,
    overlay_sampler: wgpu::Sampler,
}

impl MprPass {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let mpr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mpr-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mpr.wgsl").into()),
        });
        let contour_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("contour-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/contour.wgsl").into()),
        });

        let mpr_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mpr-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let mpr_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mpr-pipeline-layout"),
            bind_group_layouts: &[&mpr_bgl],
            push_constant_ranges: &[],
        });

        let mpr_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mpr-pipeline"),
            layout: Some(&mpr_layout),
            vertex: wgpu::VertexState {
                module: &mpr_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mpr_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let contour_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("contour-pipeline-layout"),
            bind_group_layouts: &[],
            push_constant_ranges: &[],
        });

        let contour_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("contour-pipeline"),
            layout: Some(&contour_layout),
            vertex: wgpu::VertexState {
                module: &contour_shader,
                entry_point: Some("vs_main"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 24,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 8,
                            shader_location: 1,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                    ],
                }],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &contour_shader,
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
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let overlay_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mpr-overlay-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Self {
            mpr_pipeline,
            mpr_bgl,
            contour_pipeline,
            overlay_sampler,
        }
    }

    pub fn render_into(
        &self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        frame: &MprFrame<'_>,
        volume: &ImageVolume,
        rois: &mut RoiSet,
    ) -> Result<()> {
        let device = &ctx.device;
        let queue = &ctx.queue;
        let [vp_x, vp_y, vp_w, vp_h] = frame.vp_rect;
        if vp_w == 0 || vp_h == 0 {
            return Ok(());
        }

        let plane = frame.plane;
        let vs = frame.view_state;
        let slice_index = plane.slice_from_crosshair(&volume.geometry, vs.crosshair_ijk);
        let (u_dim, v_dim, hu_slice) = volume.extract_slice(plane, slice_index)?;
        let (scale_x, scale_y) = compute_aspect_scale(&volume.geometry, plane, vp_w, vp_h);
        let (ch_u, ch_v) = plane.crosshair_norm_uv(volume.geometry.dims, vs.crosshair_ijk);

        let mut overlay_rgba = vec![0u8; u_dim * v_dim * 4];
        if vs.show_voxel_fill {
            for roi in &mut rois.rois {
                if !roi.metadata.visible {
                    continue;
                }
                let color = roi.metadata.color;
                let alpha = roi.metadata.opacity.clamp(0.05, 0.90);
                let mask = roi.ensure_voxel(&volume.geometry)?;
                let (_, _, slice_mask) = mask.extract_slice_mask(plane, slice_index)?;
                for (px_idx, &m) in slice_mask.iter().enumerate() {
                    if m > 0 {
                        let base = px_idx * 4;
                        let dst_a = overlay_rgba[base + 3] as f32 / 255.0;
                        let out_a = alpha + dst_a * (1.0 - alpha);
                        if out_a > 1e-4 {
                            for c in 0..3 {
                                let src_c = color[c] as f32 / 255.0;
                                let dst_c = overlay_rgba[base + c] as f32 / 255.0;
                                let blended =
                                    (src_c * alpha + dst_c * dst_a * (1.0 - alpha)) / out_a;
                                overlay_rgba[base + c] = (blended * 255.0).round() as u8;
                            }
                            overlay_rgba[base + 3] = (out_a * 255.0).round() as u8;
                        }
                    }
                }
            }
        }

        let hu_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mpr-hu-tex"),
            size: wgpu::Extent3d {
                width: u_dim as u32,
                height: v_dim as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            hu_tex.as_image_copy(),
            bytemuck::cast_slice(&hu_slice),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((u_dim * 4) as u32),
                rows_per_image: Some(v_dim as u32),
            },
            wgpu::Extent3d {
                width: u_dim as u32,
                height: v_dim as u32,
                depth_or_array_layers: 1,
            },
        );

        let overlay_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mpr-overlay-tex"),
            size: wgpu::Extent3d {
                width: u_dim as u32,
                height: v_dim as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            overlay_tex.as_image_copy(),
            &overlay_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((u_dim * 4) as u32),
                rows_per_image: Some(v_dim as u32),
            },
            wgpu::Extent3d {
                width: u_dim as u32,
                height: v_dim as u32,
                depth_or_array_layers: 1,
            },
        );

        let wl = vs.window_level;
        let uniforms: [f32; 12] = [
            wl.center,
            wl.width,
            u_dim as f32,
            v_dim as f32,
            ch_u,
            ch_v,
            if vs.show_crosshair { 1.0 } else { 0.0 },
            scale_x,
            scale_y,
            if vs.show_voxel_fill { 1.0 } else { 0.0 },
            0.0,
            0.0,
        ];
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mpr-uniform-buf"),
            contents: bytemuck::cast_slice(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let hu_view = hu_tex.create_view(&Default::default());
        let ov_view = overlay_tex.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mpr-bg"),
            layout: &self.mpr_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&hu_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&ov_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.overlay_sampler),
                },
            ],
        });

        let contour_verts = if vs.show_contours {
            build_contour_quad_vertices(
                &ContourBuildInput {
                    geom: &volume.geometry,
                    plane,
                    slice_index,
                    scale: [scale_x, scale_y],
                    vp_size: [vp_w, vp_h],
                },
                rois,
            )?
        } else {
            Vec::new()
        };
        let contour_vbuf = if !contour_verts.is_empty() {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("contour-vbuf"),
                    contents: bytemuck::cast_slice(&contour_verts),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            )
        } else {
            None
        };

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mpr-render-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        pass.set_viewport(vp_x as f32, vp_y as f32, vp_w as f32, vp_h as f32, 0.0, 1.0);
        pass.set_scissor_rect(vp_x, vp_y, vp_w, vp_h);
        pass.set_pipeline(&self.mpr_pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);

        if let Some(ref vbuf) = contour_vbuf {
            pass.set_pipeline(&self.contour_pipeline);
            pass.set_vertex_buffer(0, vbuf.slice(..));
            pass.draw(0..contour_verts.len() as u32, 0..1);
        }

        Ok(())
    }
}

/// Computes physical aspect-ratio scaling `(scale_x, scale_y)` inside a `(vp_w, vp_h)` viewport.
pub fn compute_aspect_scale(
    geom: &VolumeGeometry,
    plane: SlicePlane,
    vp_w: u32,
    vp_h: u32,
) -> (f32, f32) {
    let (phys_w, phys_h) = plane.slice_physical_size_mm(geom);
    let vp_aspect = (vp_w as f64) / (vp_h.max(1) as f64);
    let slice_aspect = phys_w / phys_h.max(1e-6);
    if slice_aspect > vp_aspect {
        (1.0, (vp_aspect / slice_aspect) as f32)
    } else {
        ((slice_aspect / vp_aspect) as f32, 1.0)
    }
}

fn build_contour_quad_vertices(
    input: &ContourBuildInput<'_>,
    rois: &mut RoiSet,
) -> Result<Vec<[f32; 6]>> {
    let geom = input.geom;
    let plane = input.plane;
    let slice_index = input.slice_index;
    let [scale_x, scale_y] = input.scale;
    let [vp_w, vp_h] = input.vp_size;
    let mut verts = Vec::new();
    let half_w_ndc = 1.15 * 2.0 / (vp_w.max(1) as f32);
    let half_h_ndc = 1.15 * 2.0 / (vp_h.max(1) as f32);

    let norm_to_ndc = |u_norm: f64, v_norm: f64| -> [f32; 2] {
        [
            ((u_norm as f32) * 2.0 - 1.0) * scale_x,
            (1.0 - (v_norm as f32) * 2.0) * scale_y,
        ]
    };

    for roi in &mut rois.rois {
        if !roi.metadata.visible {
            continue;
        }
        let c = [
            roi.metadata.color[0] as f32 / 255.0,
            roi.metadata.color[1] as f32 / 255.0,
            roi.metadata.color[2] as f32 / 255.0,
            0.95,
        ];

        let mut loops_ndc: Vec<Vec<[f32; 2]>> = Vec::new();
        if roi.authoritative == RepresentationKind::Mesh {
            let mesh = roi.ensure_mesh(geom)?;
            let loops_lps = slice_mesh_on_plane(mesh, geom, plane, slice_index);
            for poly_pts in loops_lps {
                let pts: Vec<[f32; 2]> = poly_pts
                    .into_iter()
                    .map(|lps| {
                        let ijk = geom.lps_to_ijk(lps);
                        let (un, vn) = plane.ijk_to_norm_uv(geom.dims, ijk);
                        norm_to_ndc(un, vn)
                    })
                    .collect();
                if pts.len() >= 3 {
                    loops_ndc.push(pts);
                }
            }
        } else if plane == SlicePlane::Axial && roi.authoritative == RepresentationKind::Contour {
            let contours = roi.ensure_contour(geom)?;
            if let Some(polys) = contours.slices.get(&(slice_index as i32)) {
                for poly in polys {
                    let pts: Vec<[f32; 2]> = poly
                        .points_lps
                        .iter()
                        .map(|&lps| {
                            let ijk = geom.lps_to_ijk(lps);
                            let (un, vn) = plane.ijk_to_norm_uv(geom.dims, ijk);
                            norm_to_ndc(un, vn)
                        })
                        .collect();
                    if pts.len() >= 3 {
                        loops_ndc.push(pts);
                    }
                }
            }
        } else {
            let mask = roi.ensure_voxel(geom)?;
            let (u_dim, v_dim, slice_mask) = mask.extract_slice_mask(plane, slice_index)?;
            let pw = u_dim + 2;
            let ph = v_dim + 2;
            let mut field = vec![0.0_f64; pw * ph];
            let mut any = false;
            for row in 0..v_dim {
                for col in 0..u_dim {
                    if slice_mask[row * u_dim + col] > 0 {
                        field[(row + 1) * pw + (col + 1)] = 1.0;
                        any = true;
                    }
                }
            }
            if any {
                let raw_loops = extract_loops_2d(&field, pw, ph, 0.5);
                let max_u = (u_dim.saturating_sub(1)).max(1) as f64;
                let max_v = (v_dim.saturating_sub(1)).max(1) as f64;
                for pts in raw_loops {
                    let ndc_pts: Vec<[f32; 2]> = pts
                        .into_iter()
                        .map(|[px, py]| norm_to_ndc((px - 1.0) / max_u, (py - 1.0) / max_v))
                        .collect();
                    if ndc_pts.len() >= 3 {
                        loops_ndc.push(ndc_pts);
                    }
                }
            }
        }

        for loop_pts in loops_ndc {
            let n = loop_pts.len();
            for i in 0..n {
                let a = loop_pts[i];
                let b = loop_pts[(i + 1) % n];
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let len = (dx * dx + dy * dy).sqrt();
                if len < 1e-6 {
                    continue;
                }
                let nx = -dy / len * half_w_ndc;
                let ny = dx / len * half_h_ndc;

                let p0 = [a[0] - nx, a[1] - ny, c[0], c[1], c[2], c[3]];
                let p1 = [a[0] + nx, a[1] + ny, c[0], c[1], c[2], c[3]];
                let p2 = [b[0] + nx, b[1] + ny, c[0], c[1], c[2], c[3]];
                let p3 = [b[0] - nx, b[1] - ny, c[0], c[1], c[2], c[3]];
                verts.extend_from_slice(&[p0, p1, p2, p0, p2, p3]);
            }
        }
    }

    Ok(verts)
}
