use glam::DVec3;
use wgpu::util::DeviceExt;

use med_core::{ImageVolume, PlaneFrame, Result, SlicePlane, VolumeGeometry};
use med_roi::{RepresentationKind, RoiSet, slice_mesh_on_plane, slice_mesh_on_plane_frame};

use crate::context::GpuContext;
use crate::renderer::ViewState;

pub struct MprFrame<'a> {
    pub vp_rect: [u32; 4],
    pub plane: SlicePlane,
    pub view_state: &'a ViewState,
}

pub struct ObliqueFrame<'a> {
    pub vp_rect: [u32; 4],
    pub view_state: &'a ViewState,
}

struct ContourBuildInput<'a> {
    geom: &'a VolumeGeometry,
    plane: SlicePlane,
    slice_index: usize,
    scale: [f32; 2],
    vp_size: [u32; 2],
    oblique_cut: Option<PlaneFrame>,
}

struct ObliqueContourInput<'a> {
    geom: &'a VolumeGeometry,
    frame: &'a PlaneFrame,
    scale: [f32; 2],
    vp_size: [u32; 2],
}

struct MprGpuUpload<'a> {
    vp_rect: [u32; 4],
    u_dim: usize,
    v_dim: usize,
    hu_slice: &'a [f32],
    overlay_rgba: &'a [u8],
    ch_uv: [f32; 2],
    scale: [f32; 2],
    view_state: &'a ViewState,
    contour_verts: &'a [[f32; 6]],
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
        let [_, _, vp_w, vp_h] = frame.vp_rect;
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
                let (_, _, slice_mask) =
                    mask.extract_slice_mask_on(&volume.geometry, plane, slice_index)?;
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

        let oblique_cut = if vs.oblique_enabled && plane != SlicePlane::Axial {
            Some(vs.active_oblique_frame(&volume.geometry))
        } else {
            None
        };
        let contour_verts = if vs.show_contours || oblique_cut.is_some() {
            build_contour_quad_vertices(
                &ContourBuildInput {
                    geom: &volume.geometry,
                    plane,
                    slice_index,
                    scale: [scale_x, scale_y],
                    vp_size: [vp_w, vp_h],
                    oblique_cut,
                },
                rois,
                vs.show_contours,
            )?
        } else {
            Vec::new()
        };

        self.upload_and_draw(
            ctx,
            encoder,
            target_view,
            &MprGpuUpload {
                vp_rect: frame.vp_rect,
                u_dim,
                v_dim,
                hu_slice: &hu_slice,
                overlay_rgba: &overlay_rgba,
                ch_uv: [ch_u, ch_v],
                scale: [scale_x, scale_y],
                view_state: vs,
                contour_verts: &contour_verts,
            },
        )
    }

    pub fn render_oblique_into(
        &self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        frame: &ObliqueFrame<'_>,
        volume: &ImageVolume,
        rois: &mut RoiSet,
    ) -> Result<()> {
        let [_, _, vp_w, vp_h] = frame.vp_rect;
        if vp_w == 0 || vp_h == 0 {
            return Ok(());
        }

        let vs = frame.view_state;
        let ob_frame = vs.active_oblique_frame(&volume.geometry);
        let (u_dim, v_dim, hu_slice) = volume.extract_oblique_slice(&ob_frame, 192, 192)?;
        let (scale_x, scale_y) =
            compute_aspect_scale_mm(ob_frame.width_mm, ob_frame.height_mm, vp_w, vp_h);
        let ch_lps = volume.geometry.ijk_to_lps([
            vs.crosshair_ijk[0] as f64,
            vs.crosshair_ijk[1] as f64,
            vs.crosshair_ijk[2] as f64,
        ]);
        let (ch_u_f64, ch_v_f64) = ob_frame.lps_to_norm_uv(ch_lps);

        let mut overlay_rgba = vec![0u8; u_dim * v_dim * 4];
        if vs.show_voxel_fill {
            let max_u = (u_dim.saturating_sub(1)).max(1) as f64;
            let max_v = (v_dim.saturating_sub(1)).max(1) as f64;
            for roi in &mut rois.rois {
                if !roi.metadata.visible {
                    continue;
                }
                let color = roi.metadata.color;
                let alpha = roi.metadata.opacity.clamp(0.05, 0.90);
                let mask = roi.ensure_voxel(&volume.geometry)?;
                for row in 0..v_dim {
                    let vn = row as f64 / max_v;
                    for col in 0..u_dim {
                        let un = col as f64 / max_u;
                        let lps = ob_frame.norm_uv_to_lps(un, vn);
                        if mask.sample_trilinear_lps(lps) >= 0.5 {
                            let base = (row * u_dim + col) * 4;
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
        }

        let contour_verts = if vs.show_contours {
            build_oblique_contour_vertices(
                &ObliqueContourInput {
                    geom: &volume.geometry,
                    frame: &ob_frame,
                    scale: [scale_x, scale_y],
                    vp_size: [vp_w, vp_h],
                },
                rois,
            )?
        } else {
            Vec::new()
        };

        self.upload_and_draw(
            ctx,
            encoder,
            target_view,
            &MprGpuUpload {
                vp_rect: frame.vp_rect,
                u_dim,
                v_dim,
                hu_slice: &hu_slice,
                overlay_rgba: &overlay_rgba,
                ch_uv: [ch_u_f64 as f32, ch_v_f64 as f32],
                scale: [scale_x, scale_y],
                view_state: vs,
                contour_verts: &contour_verts,
            },
        )
    }

    fn upload_and_draw(
        &self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        up: &MprGpuUpload<'_>,
    ) -> Result<()> {
        let device = &ctx.device;
        let queue = &ctx.queue;
        let [vp_x, vp_y, vp_w, vp_h] = up.vp_rect;
        let u_dim = up.u_dim;
        let v_dim = up.v_dim;
        let vs = up.view_state;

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
            bytemuck::cast_slice(up.hu_slice),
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
            up.overlay_rgba,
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
            up.ch_uv[0],
            up.ch_uv[1],
            if vs.show_crosshair { 1.0 } else { 0.0 },
            up.scale[0],
            up.scale[1],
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

        let contour_vbuf = if !up.contour_verts.is_empty() {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("contour-vbuf"),
                    contents: bytemuck::cast_slice(up.contour_verts),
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
            pass.draw(0..up.contour_verts.len() as u32, 0..1);
        }

        Ok(())
    }
}

/// Computes aspect-ratio scaling `(scale_x, scale_y)` from physical slice mm dimensions.
pub fn compute_aspect_scale_mm(phys_w: f64, phys_h: f64, vp_w: u32, vp_h: u32) -> (f32, f32) {
    let vp_aspect = (vp_w as f64) / (vp_h.max(1) as f64);
    let slice_aspect = phys_w / phys_h.max(1e-6);
    if slice_aspect > vp_aspect {
        (1.0, (vp_aspect / slice_aspect) as f32)
    } else {
        ((slice_aspect / vp_aspect) as f32, 1.0)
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
    compute_aspect_scale_mm(phys_w, phys_h, vp_w, vp_h)
}

fn build_contour_quad_vertices(
    input: &ContourBuildInput<'_>,
    rois: &mut RoiSet,
    show_contours: bool,
) -> Result<Vec<[f32; 6]>> {
    let geom = input.geom;
    let plane = input.plane;
    let slice_index = input.slice_index;
    let [scale_x, scale_y] = input.scale;
    let [vp_w, vp_h] = input.vp_size;
    let mut verts: Vec<[f32; 6]> = Vec::new();
    let half_px = 1.15_f32;
    let half_w = (vp_w.max(1) as f32) * 0.5;
    let half_h = (vp_h.max(1) as f32) * 0.5;

    let norm_to_ndc = |u_norm: f64, v_norm: f64| -> [f32; 2] {
        [
            ((u_norm as f32) * 2.0 - 1.0) * scale_x,
            (1.0 - (v_norm as f32) * 2.0) * scale_y,
        ]
    };

    if show_contours {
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

            let native_axial =
                if plane == SlicePlane::Axial && roi.authoritative == RepresentationKind::Contour {
                    let contours = roi.ensure_contour(geom)?;
                    if contours.basis.is_none() {
                        Some(
                            contours
                                .slices
                                .get(&(slice_index as i32))
                                .map(|polys| {
                                    polys
                                        .iter()
                                        .map(|p| p.points_lps.clone())
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default(),
                        )
                    } else {
                        None
                    }
                } else {
                    None
                };

            let loops_lps = match native_axial {
                Some(loops) => loops,
                None => {
                    let mesh = roi.ensure_mesh(geom)?;
                    slice_mesh_on_plane(mesh, geom, plane, slice_index)
                }
            };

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
                    emit_miter_ribbon_quads(&pts, half_w, half_h, half_px, c, &mut verts);
                }
            }
        }
    }

    if let Some(ob_frame) = input.oblique_cut {
        emit_oblique_cut_indicator(
            geom,
            plane,
            slice_index,
            &ob_frame,
            [scale_x, scale_y],
            [half_w, half_h],
            &mut verts,
        );
    }

    Ok(verts)
}

fn build_oblique_contour_vertices(
    input: &ObliqueContourInput<'_>,
    rois: &mut RoiSet,
) -> Result<Vec<[f32; 6]>> {
    let geom = input.geom;
    let frame = input.frame;
    let [scale_x, scale_y] = input.scale;
    let [vp_w, vp_h] = input.vp_size;
    let mut verts: Vec<[f32; 6]> = Vec::new();
    let half_px = 1.15_f32;
    let half_w = (vp_w.max(1) as f32) * 0.5;
    let half_h = (vp_h.max(1) as f32) * 0.5;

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

        let native_loops = if roi.authoritative == RepresentationKind::Contour {
            let contours = roi.ensure_contour(geom)?;
            let basis = contours.effective_basis(geom);
            if basis.is_parallel_to(frame) {
                let offset = basis.plane_offset_mm(frame.origin_lps);
                let nearest_k = (offset / basis.slice_step_mm).round() as i32;
                let dist = (offset - nearest_k as f64 * basis.slice_step_mm).abs();
                if dist <= 0.45 * basis.slice_step_mm {
                    Some(
                        contours
                            .slices
                            .get(&nearest_k)
                            .map(|polys| {
                                polys
                                    .iter()
                                    .map(|p| p.points_lps.clone())
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default(),
                    )
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let loops_lps = match native_loops {
            Some(loops) => loops,
            None => {
                let mesh = roi.ensure_mesh(geom)?;
                slice_mesh_on_plane_frame(mesh, frame)
            }
        };

        for poly_pts in loops_lps {
            let pts: Vec<[f32; 2]> = poly_pts
                .into_iter()
                .map(|lps| {
                    let (un, vn) = frame.lps_to_norm_uv(lps);
                    norm_to_ndc(un, vn)
                })
                .collect();
            if pts.len() >= 3 {
                emit_miter_ribbon_quads(&pts, half_w, half_h, half_px, c, &mut verts);
            }
        }
    }

    Ok(verts)
}

fn emit_oblique_cut_indicator(
    geom: &VolumeGeometry,
    plane: SlicePlane,
    slice_index: usize,
    ob_frame: &PlaneFrame,
    scale: [f32; 2],
    half_px_size: [f32; 2],
    verts: &mut Vec<[f32; 6]>,
) {
    let p00 =
        DVec3::from(geom.ijk_to_lps(plane.norm_uv_to_ijk_f64(geom.dims, slice_index, 0.0, 0.0)));
    let p10 =
        DVec3::from(geom.ijk_to_lps(plane.norm_uv_to_ijk_f64(geom.dims, slice_index, 1.0, 0.0)));
    let p01 =
        DVec3::from(geom.ijk_to_lps(plane.norm_uv_to_ijk_f64(geom.dims, slice_index, 0.0, 1.0)));

    let ob_o = DVec3::from(ob_frame.origin_lps);
    let ob_n = DVec3::from(ob_frame.normal);
    let c = (p00 - ob_o).dot(ob_n);
    let a = (p10 - p00).dot(ob_n);
    let b = (p01 - p00).dot(ob_n);

    let mut hits: Vec<[f64; 2]> = Vec::new();
    if b.abs() > 1e-8 {
        let v_at_u0 = -c / b;
        if (-1e-5..=(1.0 + 1e-5)).contains(&v_at_u0) {
            hits.push([0.0, v_at_u0.clamp(0.0, 1.0)]);
        }
        let v_at_u1 = -(a + c) / b;
        if (-1e-5..=(1.0 + 1e-5)).contains(&v_at_u1) {
            hits.push([1.0, v_at_u1.clamp(0.0, 1.0)]);
        }
    }
    if a.abs() > 1e-8 {
        let u_at_v0 = -c / a;
        if (-1e-5..=(1.0 + 1e-5)).contains(&u_at_v0) {
            hits.push([u_at_v0.clamp(0.0, 1.0), 0.0]);
        }
        let u_at_v1 = -(b + c) / a;
        if (-1e-5..=(1.0 + 1e-5)).contains(&u_at_v1) {
            hits.push([u_at_v1.clamp(0.0, 1.0), 1.0]);
        }
    }

    let mut unique: Vec<[f64; 2]> = Vec::new();
    for h in hits {
        if !unique
            .iter()
            .any(|p| (p[0] - h[0]).hypot(p[1] - h[1]) < 1e-4)
        {
            unique.push(h);
        }
    }
    if unique.len() < 2 {
        return;
    }

    let to_px = |uv: [f64; 2]| -> [f32; 2] {
        let ndc_x = ((uv[0] as f32) * 2.0 - 1.0) * scale[0];
        let ndc_y = (1.0 - (uv[1] as f32) * 2.0) * scale[1];
        [ndc_x * half_px_size[0], ndc_y * half_px_size[1]]
    };
    let pa = to_px(unique[0]);
    let pb = to_px(unique[1]);
    let dx = pb[0] - pa[0];
    let dy = pb[1] - pa[1];
    let len = dx.hypot(dy);
    if len < 1e-3 {
        return;
    }
    let nx = -dy / len * 1.0;
    let ny = dx / len * 1.0;
    let col = [0.18_f32, 0.83, 0.75, 0.90];
    let p0 = [
        (pa[0] - nx) / half_px_size[0],
        (pa[1] - ny) / half_px_size[1],
        col[0],
        col[1],
        col[2],
        col[3],
    ];
    let p1 = [
        (pa[0] + nx) / half_px_size[0],
        (pa[1] + ny) / half_px_size[1],
        col[0],
        col[1],
        col[2],
        col[3],
    ];
    let p2 = [
        (pb[0] + nx) / half_px_size[0],
        (pb[1] + ny) / half_px_size[1],
        col[0],
        col[1],
        col[2],
        col[3],
    ];
    let p3 = [
        (pb[0] - nx) / half_px_size[0],
        (pb[1] - ny) / half_px_size[1],
        col[0],
        col[1],
        col[2],
        col[3],
    ];
    verts.extend_from_slice(&[p0, p1, p2, p0, p2, p3]);
}

fn emit_miter_ribbon_quads(
    loop_pts_ndc: &[[f32; 2]],
    half_w: f32,
    half_h: f32,
    half_px: f32,
    color: [f32; 4],
    verts: &mut Vec<[f32; 6]>,
) {
    let mut clean: Vec<[f32; 2]> = Vec::with_capacity(loop_pts_ndc.len());
    for &ndc in loop_pts_ndc {
        let px = [ndc[0] * half_w, ndc[1] * half_h];
        if let Some(&prev) = clean.last()
            && (px[0] - prev[0]).hypot(px[1] - prev[1]) < 1e-3
        {
            continue;
        }
        clean.push(px);
    }
    if let (Some(&first), Some(&last)) = (clean.first(), clean.last())
        && (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3
    {
        clean.pop();
    }
    let n = clean.len();
    if n < 3 {
        return;
    }

    let mut edge_norms: Vec<[f32; 2]> = Vec::with_capacity(n);
    for i in 0..n {
        let a = clean[i];
        let b = clean[(i + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.hypot(dy);
        if len < 1e-6 {
            edge_norms.push([0.0, 1.0]);
        } else {
            edge_norms.push([-dy / len, dx / len]);
        }
    }

    let mut inner: Vec<[f32; 2]> = Vec::with_capacity(n);
    let mut outer: Vec<[f32; 2]> = Vec::with_capacity(n);
    for i in 0..n {
        let n_prev = edge_norms[(i + n - 1) % n];
        let n_cur = edge_norms[i];
        let bx = n_prev[0] + n_cur[0];
        let by = n_prev[1] + n_cur[1];
        let blen = bx.hypot(by);
        let (dir, miter_len) = if blen < 1e-5 {
            (n_cur, half_px)
        } else {
            let dx = bx / blen;
            let dy = by / blen;
            let dot = (dx * n_cur[0] + dy * n_cur[1]).max(0.5);
            ([dx, dy], (half_px / dot).min(half_px * 1.8))
        };
        let p = clean[i];
        inner.push([
            (p[0] - dir[0] * miter_len) / half_w,
            (p[1] - dir[1] * miter_len) / half_h,
        ]);
        outer.push([
            (p[0] + dir[0] * miter_len) / half_w,
            (p[1] + dir[1] * miter_len) / half_h,
        ]);
    }

    for i in 0..n {
        let j = (i + 1) % n;
        let p0 = [
            inner[i][0],
            inner[i][1],
            color[0],
            color[1],
            color[2],
            color[3],
        ];
        let p1 = [
            outer[i][0],
            outer[i][1],
            color[0],
            color[1],
            color[2],
            color[3],
        ];
        let p2 = [
            outer[j][0],
            outer[j][1],
            color[0],
            color[1],
            color[2],
            color[3],
        ];
        let p3 = [
            inner[j][0],
            inner[j][1],
            color[0],
            color[1],
            color[2],
            color[3],
        ];
        verts.extend_from_slice(&[p0, p1, p2, p0, p2, p3]);
    }
}
