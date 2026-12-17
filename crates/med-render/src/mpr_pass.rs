use std::collections::HashMap;

use glam::DVec3;
use wgpu::util::DeviceExt;

use med_core::{ImageVolume, PlaneFrame, Result, SlicePlane, VolumeGeometry};
use med_roi::{RepresentationKind, RoiSet, SdfDebugBoxKind};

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
    show_contours: bool,
    show_sdf_debug: bool,
    oblique_cut: Option<PlaneFrame>,
}

struct ObliqueContourInput<'a> {
    geom: &'a VolumeGeometry,
    frame: &'a PlaneFrame,
    scale: [f32; 2],
    vp_size: [u32; 2],
    show_contours: bool,
    show_sdf_debug: bool,
}

struct MprGpuUpload<'a> {
    slot_idx: usize,
    vp_rect: [u32; 4],
    u_dim: usize,
    v_dim: usize,
    hu_slice: Option<&'a [f32]>,
    overlay_rgba: Option<&'a [u8]>,
    ch_uv: [f32; 2],
    scale: [f32; 2],
    view_state: &'a ViewState,
    contour_verts: &'a [[f32; 6]],
}

type ContourLoopList = Vec<Vec<[f64; 3]>>;
type SlotContourCache = HashMap<(u32, u64, bool), ContourLoopList>;

#[derive(Debug, Default)]
struct MprSlotCache {
    volume_fp: u64,
    slice_key: u64,
    tex_dims: (u32, u32),
    hu_tex: Option<wgpu::Texture>,
    hu_view: Option<wgpu::TextureView>,
    overlay_tex: Option<wgpu::Texture>,
    overlay_view: Option<wgpu::TextureView>,
    overlay_zeroed: bool,
    overlay_key: u64,
    uniform_buf: Option<wgpu::Buffer>,
    bind_group: Option<wgpu::BindGroup>,
    contour_cache: SlotContourCache,
}

#[derive(Debug)]
pub struct MprPass {
    mpr_pipeline: wgpu::RenderPipeline,
    mpr_bgl: wgpu::BindGroupLayout,
    contour_pipeline: wgpu::RenderPipeline,
    overlay_sampler: wgpu::Sampler,
    slots: [MprSlotCache; 4],
    pub hu_hits: usize,
    pub hu_misses: usize,
    pub contour_hits: usize,
    pub contour_misses: usize,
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
            slots: Default::default(),
            hu_hits: 0,
            hu_misses: 0,
            contour_hits: 0,
            contour_misses: 0,
        }
    }

    pub fn reset_stats(&mut self) {
        self.hu_hits = 0;
        self.hu_misses = 0;
        self.contour_hits = 0;
        self.contour_misses = 0;
    }

    pub fn render_into(
        &mut self,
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
        let slot_idx = match plane {
            SlicePlane::Axial => 0,
            SlicePlane::Coronal => 1,
            SlicePlane::Sagittal => 2,
        };
        let volume_fp = volume_fingerprint(volume);
        let slice_key = orthogonal_slice_key(plane, slice_index);

        let hu_cached = self.slots[slot_idx].volume_fp == volume_fp
            && self.slots[slot_idx].slice_key == slice_key
            && self.slots[slot_idx].hu_tex.is_some();

        let (u_dim, v_dim, hu_slice_opt) = if hu_cached {
            self.hu_hits += 1;
            let (tw, th) = self.slots[slot_idx].tex_dims;
            (tw as usize, th as usize, None)
        } else {
            self.hu_misses += 1;
            let slot = &mut self.slots[slot_idx];
            slot.volume_fp = volume_fp;
            slot.slice_key = slice_key;
            slot.overlay_key = 0;
            slot.contour_cache.clear();
            let (ud, vd, hu) = volume.extract_slice(plane, slice_index)?;
            (ud, vd, Some(hu))
        };

        let (scale_x, scale_y) = compute_aspect_scale(&volume.geometry, plane, vp_w, vp_h);
        let (ch_u, ch_v) = plane.crosshair_norm_uv(volume.geometry.dims, vs.crosshair_ijk);

        let overlay_key = overlay_state_key(volume_fp, slice_key, rois);
        let overlay_rgba_opt = resolve_slot_overlay(
            &mut self.slots[slot_idx],
            OverlayRequest {
                volume,
                rois,
                u_dim,
                v_dim,
                show_voxel_fill: vs.show_voxel_fill,
                overlay_key,
            },
            OverlaySliceTarget::Orthogonal(plane, slice_index),
        )?;

        let oblique_cut = if vs.oblique_enabled && plane != SlicePlane::Axial {
            Some(vs.active_oblique_frame(&volume.geometry))
        } else {
            None
        };
        let contour_verts = if vs.show_contours || vs.show_sdf_debug || oblique_cut.is_some() {
            let (c_verts, hits, misses) = build_contour_quad_vertices(
                &ContourBuildInput {
                    geom: &volume.geometry,
                    plane,
                    slice_index,
                    scale: [scale_x, scale_y],
                    vp_size: [vp_w, vp_h],
                    show_contours: vs.show_contours,
                    show_sdf_debug: vs.show_sdf_debug,
                    oblique_cut,
                },
                rois,
                &mut self.slots[slot_idx].contour_cache,
            )?;
            self.contour_hits += hits;
            self.contour_misses += misses;
            c_verts
        } else {
            Vec::new()
        };

        self.upload_and_draw(
            ctx,
            encoder,
            target_view,
            &MprGpuUpload {
                slot_idx,
                vp_rect: frame.vp_rect,
                u_dim,
                v_dim,
                hu_slice: hu_slice_opt.as_deref(),
                overlay_rgba: overlay_rgba_opt.as_deref(),
                ch_uv: [ch_u, ch_v],
                scale: [scale_x, scale_y],
                view_state: vs,
                contour_verts: &contour_verts,
            },
        )
    }

    pub fn render_oblique_into(
        &mut self,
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

        let slot_idx = 3;
        let vs = frame.view_state;
        let ob_frame = vs.active_oblique_frame(&volume.geometry);
        let volume_fp = volume_fingerprint(volume);
        let slice_key = oblique_frame_key(&ob_frame);

        let hu_cached = self.slots[slot_idx].volume_fp == volume_fp
            && self.slots[slot_idx].slice_key == slice_key
            && self.slots[slot_idx].hu_tex.is_some();

        let (u_dim, v_dim, hu_slice_opt) = if hu_cached {
            self.hu_hits += 1;
            let (tw, th) = self.slots[slot_idx].tex_dims;
            (tw as usize, th as usize, None)
        } else {
            self.hu_misses += 1;
            let slot = &mut self.slots[slot_idx];
            slot.volume_fp = volume_fp;
            slot.slice_key = slice_key;
            slot.overlay_key = 0;
            slot.contour_cache.clear();
            let (ud, vd, hu) = volume.extract_oblique_slice(&ob_frame, 192, 192)?;
            (ud, vd, Some(hu))
        };

        let (scale_x, scale_y) =
            compute_aspect_scale_mm(ob_frame.width_mm, ob_frame.height_mm, vp_w, vp_h);
        let ch_lps = volume.geometry.ijk_to_lps([
            vs.crosshair_ijk[0] as f64,
            vs.crosshair_ijk[1] as f64,
            vs.crosshair_ijk[2] as f64,
        ]);
        let (ch_u_f64, ch_v_f64) = ob_frame.lps_to_norm_uv(ch_lps);

        let overlay_key = overlay_state_key(volume_fp, slice_key, rois);
        let overlay_rgba_opt = resolve_slot_overlay(
            &mut self.slots[slot_idx],
            OverlayRequest {
                volume,
                rois,
                u_dim,
                v_dim,
                show_voxel_fill: vs.show_voxel_fill,
                overlay_key,
            },
            OverlaySliceTarget::Oblique(&ob_frame),
        )?;

        let contour_verts = if vs.show_contours || vs.show_sdf_debug {
            let (c_verts, hits, misses) = build_oblique_contour_vertices(
                &ObliqueContourInput {
                    geom: &volume.geometry,
                    frame: &ob_frame,
                    scale: [scale_x, scale_y],
                    vp_size: [vp_w, vp_h],
                    show_contours: vs.show_contours,
                    show_sdf_debug: vs.show_sdf_debug,
                },
                rois,
                &mut self.slots[slot_idx].contour_cache,
            )?;
            self.contour_hits += hits;
            self.contour_misses += misses;
            c_verts
        } else {
            Vec::new()
        };

        self.upload_and_draw(
            ctx,
            encoder,
            target_view,
            &MprGpuUpload {
                slot_idx,
                vp_rect: frame.vp_rect,
                u_dim,
                v_dim,
                hu_slice: hu_slice_opt.as_deref(),
                overlay_rgba: overlay_rgba_opt.as_deref(),
                ch_uv: [ch_u_f64 as f32, ch_v_f64 as f32],
                scale: [scale_x, scale_y],
                view_state: vs,
                contour_verts: &contour_verts,
            },
        )
    }

    fn upload_and_draw(
        &mut self,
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
        let slot = &mut self.slots[up.slot_idx];
        let dims_u32 = (u_dim as u32, v_dim as u32);
        let need_alloc = slot.tex_dims != dims_u32
            || slot.hu_tex.is_none()
            || slot.overlay_tex.is_none()
            || slot.uniform_buf.is_none()
            || slot.bind_group.is_none();

        if need_alloc {
            let hu_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mpr-hu-tex"),
                size: wgpu::Extent3d {
                    width: dims_u32.0,
                    height: dims_u32.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let overlay_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mpr-overlay-tex"),
                size: wgpu::Extent3d {
                    width: dims_u32.0,
                    height: dims_u32.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let hu_view = hu_tex.create_view(&Default::default());
            let ov_view = overlay_tex.create_view(&Default::default());
            let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mpr-uniform-buf"),
                size: 48,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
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
            slot.tex_dims = dims_u32;
            slot.hu_tex = Some(hu_tex);
            slot.hu_view = Some(hu_view);
            slot.overlay_tex = Some(overlay_tex);
            slot.overlay_view = Some(ov_view);
            slot.uniform_buf = Some(uniform_buf);
            slot.bind_group = Some(bind_group);
            slot.overlay_zeroed = false;
        }

        if let (Some(hu_slice), Some(hu_tex)) = (up.hu_slice, slot.hu_tex.as_ref()) {
            queue.write_texture(
                hu_tex.as_image_copy(),
                bytemuck::cast_slice(hu_slice),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((u_dim * 4) as u32),
                    rows_per_image: Some(v_dim as u32),
                },
                wgpu::Extent3d {
                    width: dims_u32.0,
                    height: dims_u32.1,
                    depth_or_array_layers: 1,
                },
            );
        }

        if let (Some(overlay_rgba), Some(overlay_tex)) =
            (up.overlay_rgba, slot.overlay_tex.as_ref())
        {
            queue.write_texture(
                overlay_tex.as_image_copy(),
                overlay_rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((u_dim * 4) as u32),
                    rows_per_image: Some(v_dim as u32),
                },
                wgpu::Extent3d {
                    width: dims_u32.0,
                    height: dims_u32.1,
                    depth_or_array_layers: 1,
                },
            );
        }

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
        if let Some(ref uniform_buf) = slot.uniform_buf {
            queue.write_buffer(uniform_buf, 0, bytemuck::cast_slice(&uniforms));
        }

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

        let Some(ref bind_group) = slot.bind_group else {
            return Ok(());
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
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);

        if let Some(ref vbuf) = contour_vbuf {
            pass.set_pipeline(&self.contour_pipeline);
            pass.set_vertex_buffer(0, vbuf.slice(..));
            pass.draw(0..up.contour_verts.len() as u32, 0..1);
        }

        Ok(())
    }
}

#[inline]
fn fnv1a_extend(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001B3);
    }
    h
}

#[inline]
fn fnv1a_u64(h: u64, val: u64) -> u64 {
    fnv1a_extend(h, &val.to_le_bytes())
}

fn volume_fingerprint(volume: &ImageVolume) -> u64 {
    let mut h = 0xcbf29ce484222325_u64;
    let g = &volume.geometry;
    for d in g.dims {
        h = fnv1a_u64(h, d as u64);
    }
    for v in g.origin_lps {
        h = fnv1a_u64(h, v.to_bits());
    }
    for v in g.spacing_mm {
        h = fnv1a_u64(h, v.to_bits());
    }
    for row in g.direction {
        for v in row {
            h = fnv1a_u64(h, v.to_bits());
        }
    }
    h = fnv1a_extend(h, volume.modality.as_bytes());
    h = fnv1a_extend(h, volume.series_description.as_bytes());
    let n = volume.voxels.len();
    h = fnv1a_u64(h, n as u64);
    if n > 0 {
        let step = (n / 8).max(1);
        for sample in (0..8).map(|k| volume.voxels[(k * step).min(n - 1)]) {
            h = fnv1a_u64(h, sample.to_bits() as u64);
        }
    }
    h
}

fn orthogonal_slice_key(plane: SlicePlane, slice_index: usize) -> u64 {
    let tag = match plane {
        SlicePlane::Axial => 1_u64,
        SlicePlane::Coronal => 2_u64,
        SlicePlane::Sagittal => 3_u64,
    };
    fnv1a_u64(fnv1a_u64(0xcbf29ce484222325_u64, tag), slice_index as u64)
}

fn oblique_frame_key(frame: &PlaneFrame) -> u64 {
    let mut h = 0xcbf29ce484222325_u64;
    for arr in [frame.origin_lps, frame.u_axis, frame.v_axis, frame.normal] {
        for v in arr {
            h = fnv1a_u64(h, v.to_bits());
        }
    }
    h = fnv1a_u64(h, frame.width_mm.to_bits());
    fnv1a_u64(h, frame.height_mm.to_bits())
}

fn overlay_state_key(volume_fp: u64, slice_key: u64, rois: &RoiSet) -> u64 {
    let mut h = fnv1a_u64(volume_fp, slice_key);
    for roi in &rois.rois {
        h = fnv1a_u64(h, roi.id.0 as u64);
        h = fnv1a_u64(h, roi.generation);
        h = fnv1a_u64(h, u64::from(roi.metadata.visible));
        h = fnv1a_extend(h, &roi.metadata.color);
        h = fnv1a_u64(h, roi.metadata.opacity.to_bits() as u64);
    }
    h
}

enum OverlaySliceTarget<'a> {
    Orthogonal(SlicePlane, usize),
    Oblique(&'a PlaneFrame),
}

struct OverlayRequest<'a> {
    volume: &'a ImageVolume,
    rois: &'a mut RoiSet,
    u_dim: usize,
    v_dim: usize,
    show_voxel_fill: bool,
    overlay_key: u64,
}

fn resolve_slot_overlay(
    slot: &mut MprSlotCache,
    req: OverlayRequest<'_>,
    target: OverlaySliceTarget<'_>,
) -> Result<Option<Vec<u8>>> {
    let dims_match =
        slot.tex_dims == (req.u_dim as u32, req.v_dim as u32) && slot.overlay_tex.is_some();
    if !req.show_voxel_fill {
        if dims_match && slot.overlay_zeroed {
            return Ok(None);
        }
        slot.overlay_zeroed = true;
        slot.overlay_key = 0;
        return Ok(Some(vec![0u8; req.u_dim * req.v_dim * 4]));
    }

    if dims_match && !slot.overlay_zeroed && slot.overlay_key == req.overlay_key {
        return Ok(None);
    }

    let mut overlay_rgba = vec![0u8; req.u_dim * req.v_dim * 4];
    match target {
        OverlaySliceTarget::Orthogonal(plane, slice_index) => {
            for roi in &mut req.rois.rois {
                if !roi.metadata.visible {
                    continue;
                }
                let color = roi.metadata.color;
                let alpha = roi.metadata.opacity.clamp(0.05, 0.90);
                let mask = roi.ensure_voxel(&req.volume.geometry)?;
                let (_, _, slice_mask) =
                    mask.extract_slice_mask_on(&req.volume.geometry, plane, slice_index)?;
                for (px_idx, &m) in slice_mask.iter().enumerate() {
                    if m > 0 {
                        blend_overlay_px(&mut overlay_rgba, px_idx, color, alpha);
                    }
                }
            }
        }
        OverlaySliceTarget::Oblique(ob_frame) => {
            let max_u = (req.u_dim.saturating_sub(1)).max(1) as f64;
            let max_v = (req.v_dim.saturating_sub(1)).max(1) as f64;
            for roi in &mut req.rois.rois {
                if !roi.metadata.visible {
                    continue;
                }
                let color = roi.metadata.color;
                let alpha = roi.metadata.opacity.clamp(0.05, 0.90);
                let mask = roi.ensure_voxel(&req.volume.geometry)?;
                for row in 0..req.v_dim {
                    let vn = row as f64 / max_v;
                    for col in 0..req.u_dim {
                        let un = col as f64 / max_u;
                        let lps = ob_frame.norm_uv_to_lps(un, vn);
                        if mask.sample_trilinear_lps(lps) >= 0.5 {
                            blend_overlay_px(
                                &mut overlay_rgba,
                                row * req.u_dim + col,
                                color,
                                alpha,
                            );
                        }
                    }
                }
            }
        }
    }

    slot.overlay_zeroed = false;
    slot.overlay_key = req.overlay_key;
    Ok(Some(overlay_rgba))
}

#[inline]
fn blend_overlay_px(overlay_rgba: &mut [u8], px_idx: usize, color: [u8; 4], alpha: f32) {
    let base = px_idx * 4;
    let dst_a = overlay_rgba[base + 3] as f32 / 255.0;
    let out_a = alpha + dst_a * (1.0 - alpha);
    if out_a > 1e-4 {
        for c in 0..3 {
            let src_c = color[c] as f32 / 255.0;
            let dst_c = overlay_rgba[base + c] as f32 / 255.0;
            let blended = (src_c * alpha + dst_c * dst_a * (1.0 - alpha)) / out_a;
            overlay_rgba[base + c] = (blended * 255.0).round() as u8;
        }
        overlay_rgba[base + 3] = (out_a * 255.0).round() as u8;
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
    contour_cache: &mut SlotContourCache,
) -> Result<(Vec<[f32; 6]>, usize, usize)> {
    let geom = input.geom;
    let plane = input.plane;
    let slice_index = input.slice_index;
    let [scale_x, scale_y] = input.scale;
    let [vp_w, vp_h] = input.vp_size;
    let mut verts: Vec<[f32; 6]> = Vec::new();
    let half_px = 1.15_f32;
    let half_w = (vp_w.max(1) as f32) * 0.5;
    let half_h = (vp_h.max(1) as f32) * 0.5;
    let mut hits = 0usize;
    let mut misses = 0usize;

    let norm_to_ndc = |u_norm: f64, v_norm: f64| -> [f32; 2] {
        [
            ((u_norm as f32) * 2.0 - 1.0) * scale_x,
            (1.0 - (v_norm as f32) * 2.0) * scale_y,
        ]
    };

    if input.show_contours {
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

            let is_native =
                plane == SlicePlane::Axial && roi.authoritative == RepresentationKind::Contour;
            let cache_key = (roi.id.0, roi.generation, is_native);
            if !contour_cache.contains_key(&cache_key) {
                misses += 1;
                contour_cache.retain(|&(id, _, _), _| id != roi.id.0);
                let native_axial = if is_native {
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
                let loops = match native_axial {
                    Some(l) => l,
                    None => roi.slice_mesh_on_plane_cached(geom, plane, slice_index)?,
                };
                contour_cache.insert(cache_key, loops);
            } else {
                hits += 1;
            }

            if let Some(loops_lps) = contour_cache.get(&cache_key) {
                for poly_pts in loops_lps {
                    let pts: Vec<[f32; 2]> = poly_pts
                        .iter()
                        .map(|&lps| {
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
    }

    if input.show_sdf_debug {
        let plane_frame = PlaneFrame::from_orthogonal(geom, plane, slice_index);
        emit_sdf_debug_boxes_2d(
            &SdfDebugOverlayInput {
                geom,
                plane_frame: &plane_frame,
                ortho_plane: Some(plane),
                scale: [scale_x, scale_y],
                vp_size: [vp_w, vp_h],
            },
            rois,
            &mut verts,
        )?;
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

    Ok((verts, hits, misses))
}

fn build_oblique_contour_vertices(
    input: &ObliqueContourInput<'_>,
    rois: &mut RoiSet,
    contour_cache: &mut SlotContourCache,
) -> Result<(Vec<[f32; 6]>, usize, usize)> {
    let geom = input.geom;
    let frame = input.frame;
    let [scale_x, scale_y] = input.scale;
    let [vp_w, vp_h] = input.vp_size;
    let mut verts: Vec<[f32; 6]> = Vec::new();
    let half_px = 1.15_f32;
    let half_w = (vp_w.max(1) as f32) * 0.5;
    let half_h = (vp_h.max(1) as f32) * 0.5;
    let mut hits = 0usize;
    let mut misses = 0usize;

    let norm_to_ndc = |u_norm: f64, v_norm: f64| -> [f32; 2] {
        [
            ((u_norm as f32) * 2.0 - 1.0) * scale_x,
            (1.0 - (v_norm as f32) * 2.0) * scale_y,
        ]
    };

    if input.show_contours {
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

            let is_native = roi.authoritative == RepresentationKind::Contour;
            let cache_key = (roi.id.0, roi.generation, is_native);
            if !contour_cache.contains_key(&cache_key) {
                misses += 1;
                contour_cache.retain(|&(id, _, _), _| id != roi.id.0);
                let native_loops = if is_native {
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
                let loops = match native_loops {
                    Some(l) => l,
                    None => roi.slice_mesh_on_plane_frame_cached(geom, frame)?,
                };
                contour_cache.insert(cache_key, loops);
            } else {
                hits += 1;
            }

            if let Some(loops_lps) = contour_cache.get(&cache_key) {
                for poly_pts in loops_lps {
                    let pts: Vec<[f32; 2]> = poly_pts
                        .iter()
                        .map(|&lps| {
                            let (un, vn) = frame.lps_to_norm_uv(lps);
                            norm_to_ndc(un, vn)
                        })
                        .collect();
                    if pts.len() >= 3 {
                        emit_miter_ribbon_quads(&pts, half_w, half_h, half_px, c, &mut verts);
                    }
                }
            }
        }
    }

    if input.show_sdf_debug {
        emit_sdf_debug_boxes_2d(
            &SdfDebugOverlayInput {
                geom,
                plane_frame: frame,
                ortho_plane: None,
                scale: [scale_x, scale_y],
                vp_size: [vp_w, vp_h],
            },
            rois,
            &mut verts,
        )?;
    }

    Ok((verts, hits, misses))
}

struct SdfDebugOverlayInput<'a> {
    geom: &'a VolumeGeometry,
    plane_frame: &'a PlaneFrame,
    ortho_plane: Option<SlicePlane>,
    scale: [f32; 2],
    vp_size: [u32; 2],
}

fn sdf_debug_box_color_2d(kind: SdfDebugBoxKind) -> Option<[f32; 4]> {
    match kind {
        SdfDebugBoxKind::MacroTile => None,
        SdfDebugBoxKind::SolidInside => Some([0.15, 0.45, 0.85, 0.30]),
        SdfDebugBoxKind::NarrowBandL0 => Some([0.22, 0.74, 0.97, 0.55]),
        SdfDebugBoxKind::NarrowBandL1 => Some([0.65, 0.55, 0.98, 0.68]),
        SdfDebugBoxKind::NarrowBandL2 => Some([0.98, 0.75, 0.14, 0.85]),
        SdfDebugBoxKind::DirtyRecent => Some([1.0, 0.42, 0.18, 0.95]),
    }
}

fn intersect_aabb_with_plane(
    bmin: [f32; 3],
    bmax: [f32; 3],
    frame: &PlaneFrame,
) -> Vec<[f64; 3]> {
    let corners = [
        DVec3::new(bmin[0] as f64, bmin[1] as f64, bmin[2] as f64),
        DVec3::new(bmax[0] as f64, bmin[1] as f64, bmin[2] as f64),
        DVec3::new(bmax[0] as f64, bmax[1] as f64, bmin[2] as f64),
        DVec3::new(bmin[0] as f64, bmax[1] as f64, bmin[2] as f64),
        DVec3::new(bmin[0] as f64, bmin[1] as f64, bmax[2] as f64),
        DVec3::new(bmax[0] as f64, bmin[1] as f64, bmax[2] as f64),
        DVec3::new(bmax[0] as f64, bmax[1] as f64, bmax[2] as f64),
        DVec3::new(bmin[0] as f64, bmax[1] as f64, bmax[2] as f64),
    ];
    let o = DVec3::from(frame.origin_lps);
    let n = DVec3::from(frame.normal);
    let dists: [f64; 8] = std::array::from_fn(|i| (corners[i] - o).dot(n));
    if dists.iter().all(|&d| d > 1e-6) || dists.iter().all(|&d| d < -1e-6) {
        return Vec::new();
    }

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
    let mut hits: Vec<DVec3> = Vec::with_capacity(6);
    for (ia, ib) in edges {
        let da = dists[ia];
        let db = dists[ib];
        if (da <= 0.0 && db >= 0.0) || (da >= 0.0 && db <= 0.0) {
            if (da - db).abs() > 1e-9 {
                let t = (da / (da - db)).clamp(0.0, 1.0);
                hits.push(corners[ia] + (corners[ib] - corners[ia]) * t);
            } else if da.abs() <= 1e-6 {
                hits.push(corners[ia]);
                hits.push(corners[ib]);
            }
        }
    }

    let mut unique: Vec<DVec3> = Vec::with_capacity(hits.len());
    for p in hits {
        if !unique.iter().any(|q| p.distance_squared(*q) < 1e-8) {
            unique.push(p);
        }
    }
    if unique.len() < 3 {
        return Vec::new();
    }

    let u = DVec3::from(frame.u_axis);
    let v = DVec3::from(frame.v_axis);
    let mut pts_uv: Vec<([f64; 3], f64, f64)> = unique
        .into_iter()
        .map(|p| ([p.x, p.y, p.z], (p - o).dot(u), (p - o).dot(v)))
        .collect();
    let inv = 1.0 / (pts_uv.len() as f64);
    let cu = pts_uv.iter().map(|p| p.1).sum::<f64>() * inv;
    let cv = pts_uv.iter().map(|p| p.2).sum::<f64>() * inv;
    pts_uv.sort_by(|a, b| {
        let aa = (a.2 - cv).atan2(a.1 - cu);
        let ba = (b.2 - cv).atan2(b.1 - cu);
        aa.total_cmp(&ba)
    });
    pts_uv.into_iter().map(|(p, _, _)| p).collect()
}

fn emit_sdf_debug_boxes_2d(
    input: &SdfDebugOverlayInput<'_>,
    rois: &mut RoiSet,
    verts: &mut Vec<[f32; 6]>,
) -> Result<()> {
    let half_w = (input.vp_size[0].max(1) as f32) * 0.5;
    let half_h = (input.vp_size[1].max(1) as f32) * 0.5;
    let [scale_x, scale_y] = input.scale;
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
        let snap = roi.ensure_sdf_debug_snapshot(input.geom)?;
        for b in &snap.boxes {
            let Some(col) = sdf_debug_box_color_2d(b.kind) else {
                continue;
            };
            let poly = intersect_aabb_with_plane(b.min_lps, b.max_lps, input.plane_frame);
            if poly.len() < 3 {
                continue;
            }
            let pts_ndc: Vec<[f32; 2]> = poly
                .into_iter()
                .map(|lps| {
                    let (un, vn) = match input.ortho_plane {
                        Some(plane) => {
                            let ijk = input.geom.lps_to_ijk(lps);
                            plane.ijk_to_norm_uv(input.geom.dims, ijk)
                        }
                        None => input.plane_frame.lps_to_norm_uv(lps),
                    };
                    norm_to_ndc(un, vn)
                })
                .collect();
            emit_miter_ribbon_quads(&pts_ndc, half_w, half_h, 0.75, col, verts);
        }
    }
    Ok(())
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
