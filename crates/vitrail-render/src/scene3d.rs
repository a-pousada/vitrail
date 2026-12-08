use bytemuck::{Pod, Zeroable};
use vitrail_format::{SceneCamera, SceneGeneral, SceneLight, SceneLightKind};

#[derive(Debug, Clone)]
pub struct PerspectiveCamera {
    pub eye: [f32; 3],
    pub center: [f32; 3],
    pub up: [f32; 3],
    pub fov_deg: f32,
    pub near_z: f32,
    pub far_z: f32,
}

impl Default for PerspectiveCamera {
    fn default() -> Self {
        Self {
            eye: [0.0, 0.0, 100.0],
            center: [0.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            fov_deg: 50.0,
            near_z: 0.01,
            far_z: 10000.0,
        }
    }
}

impl PerspectiveCamera {
    /// Evaluates a `SceneCamera` (including `camera.paths` keyframe interpolation and pointer parallax).
    pub fn from_scene_camera(
        cam: &SceneCamera,
        elapsed_secs: f32,
        pointer_norm: [f32; 2],
        parallax_amount: f32,
    ) -> Self {
        let mut eye = cam.eye;
        let mut center = cam.center;
        let mut up = cam.up;

        if let Some(path) = cam.paths.first()
            && !path.keyframes.is_empty()
        {
            if path.keyframes.len() == 1 || path.duration <= 1e-4 {
                let k = &path.keyframes[0];
                eye = k.eye;
                center = k.center;
                up = k.up;
            } else {
                let t_loop = elapsed_secs.rem_euclid(path.duration);
                let mut k0 = &path.keyframes[0];
                let mut k1 = &path.keyframes[path.keyframes.len() - 1];
                for win in path.keyframes.windows(2) {
                    if t_loop >= win[0].time && t_loop <= win[1].time {
                        k0 = &win[0];
                        k1 = &win[1];
                        break;
                    }
                }
                let span = (k1.time - k0.time).max(1e-4);
                let alpha = ((t_loop - k0.time) / span).clamp(0.0, 1.0);
                eye = lerp3(k0.eye, k1.eye, alpha);
                center = lerp3(k0.center, k1.center, alpha);
                up = normalize3(lerp3(k0.up, k1.up, alpha));
            }
        }

        if parallax_amount.abs() > 1e-5 {
            let px = (pointer_norm[0] - 0.5) * parallax_amount * 20.0;
            let py = (0.5 - pointer_norm[1]) * parallax_amount * 20.0;
            eye[0] += px;
            eye[1] += py;
        }

        Self {
            eye,
            center,
            up,
            fov_deg: cam.fov.clamp(5.0, 160.0),
            near_z: cam.nearz.max(0.001),
            far_z: cam.farz.max(cam.nearz + 1.0),
        }
    }

    /// Right-handed `look_at_rh` * `perspective_rh` matrix in column-major order for `wgpu` (`Z in [0..1]`).
    pub fn view_proj_matrix(&self, aspect: f32) -> [[f32; 4]; 4] {
        let view = look_at_rh(self.eye, self.center, self.up);
        let proj = perspective_rh_zo(
            self.fov_deg.to_radians(),
            aspect.max(0.01),
            self.near_z,
            self.far_z,
        );
        mul_mat4(proj, view)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable, Default)]
pub struct GpuLight3D {
    pub pos_kind: [f32; 4],
    pub dir_radius: [f32; 4],
    pub color_intensity: [f32; 4],
    pub cone_shadow: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct LightingV1Uniforms {
    pub ambient_pad: [f32; 4],
    pub skylight_pad: [f32; 4],
    pub fog_color_start: [f32; 4],
    pub eye_fog_end: [f32; 4],
    pub light_count: [u32; 4],
    pub lights: [GpuLight3D; 4],
}

impl Default for LightingV1Uniforms {
    fn default() -> Self {
        Self {
            ambient_pad: [0.2, 0.2, 0.2, 1.0],
            skylight_pad: [0.3, 0.3, 0.3, 1.0],
            fog_color_start: [0.0; 4],
            eye_fog_end: [0.0, 0.0, 100.0, 0.0],
            light_count: [0; 4],
            lights: [GpuLight3D::default(); 4],
        }
    }
}

impl LightingV1Uniforms {
    pub fn from_scene(general: &SceneGeneral, lights: &[SceneLight], eye: [f32; 3]) -> Self {
        let mut out = Self {
            ambient_pad: [
                general.ambientcolor[0],
                general.ambientcolor[1],
                general.ambientcolor[2],
                1.0,
            ],
            skylight_pad: [
                general.skylightcolor[0],
                general.skylightcolor[1],
                general.skylightcolor[2],
                1.0,
            ],
            fog_color_start: [
                general.fogcolor[0],
                general.fogcolor[1],
                general.fogcolor[2],
                general.fogstart,
            ],
            eye_fog_end: [eye[0], eye[1], eye[2], general.fogend],
            light_count: [lights.len().min(4) as u32, 0, 0, 0],
            lights: [GpuLight3D::default(); 4],
        };
        for (idx, l) in lights.iter().take(4).enumerate() {
            let kind_id = match l.kind {
                SceneLightKind::Point => 0.0,
                SceneLightKind::Spot => 1.0,
                SceneLightKind::Directional => 2.0,
                SceneLightKind::Tube => 3.0,
            };
            let dir = forward_from_angles(l.angles);
            out.lights[idx] = GpuLight3D {
                pos_kind: [l.origin[0], l.origin[1], l.origin[2], kind_id],
                dir_radius: [dir[0], dir[1], dir[2], l.radius.max(1.0)],
                color_intensity: [l.color[0], l.color[1], l.color[2], l.intensity.max(0.0)],
                cone_shadow: [
                    l.cone_angle.to_radians().cos(),
                    if l.cast_shadows { 1.0 } else { 0.0 },
                    0.0,
                    0.0,
                ],
            };
        }
        out
    }
}

/// CPU reference implementation of clean-room `LightingV1` (hemisphere ambient + Lambert/Blinn-Phong + fog).
pub fn evaluate_lighting_v1(
    u: &LightingV1Uniforms,
    world_pos: [f32; 3],
    normal: [f32; 3],
    albedo: [f32; 3],
) -> [f32; 3] {
    let n = normalize3(normal);
    let hemi = (n[1] * 0.5 + 0.5).clamp(0.0, 1.0);
    let mut lit = [
        albedo[0] * (u.ambient_pad[0] * (1.0 - hemi) + u.skylight_pad[0] * hemi),
        albedo[1] * (u.ambient_pad[1] * (1.0 - hemi) + u.skylight_pad[1] * hemi),
        albedo[2] * (u.ambient_pad[2] * (1.0 - hemi) + u.skylight_pad[2] * hemi),
    ];

    let count = (u.light_count[0] as usize).min(4);
    for l in &u.lights[..count] {
        let kind = l.pos_kind[3].round() as i32;
        let (l_dir, atten) = if kind == 2 {
            // Directional light
            (
                normalize3([-l.dir_radius[0], -l.dir_radius[1], -l.dir_radius[2]]),
                1.0,
            )
        } else {
            let delta = [
                l.pos_kind[0] - world_pos[0],
                l.pos_kind[1] - world_pos[1],
                l.pos_kind[2] - world_pos[2],
            ];
            let dist = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2])
                .sqrt()
                .max(1e-4);
            let radius = l.dir_radius[3].max(1.0);
            let falloff = (1.0 - (dist / radius).clamp(0.0, 1.0)).powi(2);
            ([delta[0] / dist, delta[1] / dist, delta[2] / dist], falloff)
        };
        let ndotl = (n[0] * l_dir[0] + n[1] * l_dir[1] + n[2] * l_dir[2]).max(0.0);
        let contrib = ndotl * atten * l.color_intensity[3];
        lit[0] += albedo[0] * l.color_intensity[0] * contrib;
        lit[1] += albedo[1] * l.color_intensity[1] * contrib;
        lit[2] += albedo[2] * l.color_intensity[2] * contrib;
    }

    let fog_end = u.eye_fog_end[3];
    let fog_start = u.fog_color_start[3];
    if fog_end > fog_start {
        let dx = world_pos[0] - u.eye_fog_end[0];
        let dy = world_pos[1] - u.eye_fog_end[1];
        let dz = world_pos[2] - u.eye_fog_end[2];
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        let fog_f = ((dist - fog_start) / (fog_end - fog_start)).clamp(0.0, 1.0);
        lit = lerp3(
            lit,
            [
                u.fog_color_start[0],
                u.fog_color_start[1],
                u.fog_color_start[2],
            ],
            fog_f,
        );
    }

    lit
}

pub fn parse_cull_mode(cullmode: Option<&str>) -> Option<wgpu::Face> {
    match cullmode
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("nocull") | Some("none") | Some("off") => None,
        Some("front") => Some(wgpu::Face::Front),
        Some("normal") | Some("back") | None => Some(wgpu::Face::Back),
        Some(_) => Some(wgpu::Face::Back),
    }
}

pub fn parse_depth_stencil_state(
    depthtest: Option<&str>,
    depthwrite: Option<&str>,
) -> wgpu::DepthStencilState {
    let depth_compare = match depthtest
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("disabled") | Some("none") | Some("always") => wgpu::CompareFunction::Always,
        Some("greater") => wgpu::CompareFunction::Greater,
        Some("greaterequal") => wgpu::CompareFunction::GreaterEqual,
        _ => wgpu::CompareFunction::LessEqual,
    };
    let depth_write_enabled = !matches!(
        depthwrite
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("disabled") | Some("false") | Some("off")
    );
    wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(depth_write_enabled),
        depth_compare: Some(depth_compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn forward_from_angles(angles_deg: [f32; 3]) -> [f32; 3] {
    let pitch = angles_deg[0].to_radians();
    let yaw = angles_deg[1].to_radians();
    normalize3([
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    ])
}

fn look_at_rh(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = normalize3([center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]]);
    let s = normalize3(cross3(f, up));
    let u = cross3(s, f);
    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0],
    ]
}

fn perspective_rh_zo(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y_rad * 0.5).tan();
    let nf = 1.0 / (near - far);
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far * nf, -1.0],
        [0.0, 0.0, far * near * nf, 0.0],
    ]
}

pub fn mul_mat4(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] =
                a[0][r] * b[c][0] + a[1][r] * b[c][1] + a[2][r] * b[c][2] + a[3][r] * b[c][3];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use vitrail_format::{SceneCameraKeyframe, SceneCameraPath};

    fn transform_point(m: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 4] {
        [
            m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
            m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
            m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
            m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3],
        ]
    }

    #[test]
    fn perspective_camera_maps_center_inside_wgpu_clip_range() {
        let cam = PerspectiveCamera {
            eye: [0.0, 0.0, 100.0],
            center: [0.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            fov_deg: 60.0,
            near_z: 1.0,
            far_z: 1000.0,
        };
        let vp = cam.view_proj_matrix(16.0 / 9.0);
        let clip = transform_point(vp, [0.0, 0.0, 0.0]);
        let ndc_z = clip[2] / clip[3];
        assert!(
            ndc_z > 0.0 && ndc_z < 1.0,
            "expected wgpu Z in (0,1), got {ndc_z}"
        );
    }

    #[test]
    fn camera_paths_interpolate_smoothly() {
        let cam = SceneCamera {
            paths: vec![SceneCameraPath {
                name: "pan".into(),
                duration: 10.0,
                keyframes: vec![
                    SceneCameraKeyframe {
                        time: 0.0,
                        eye: [0.0, 0.0, 100.0],
                        center: [0.0, 0.0, 0.0],
                        up: [0.0, 1.0, 0.0],
                    },
                    SceneCameraKeyframe {
                        time: 10.0,
                        eye: [100.0, 0.0, 100.0],
                        center: [0.0, 0.0, 0.0],
                        up: [0.0, 1.0, 0.0],
                    },
                ],
            }],
            ..Default::default()
        };
        let mid = PerspectiveCamera::from_scene_camera(&cam, 5.0, [0.5, 0.5], 0.0);
        assert!((mid.eye[0] - 50.0).abs() < 1e-4);
    }

    #[test]
    fn lighting_v1_layout_and_shading_work() {
        assert_eq!(std::mem::size_of::<GpuLight3D>(), 64);
        let general = SceneGeneral {
            ambientcolor: [0.1, 0.1, 0.1],
            skylightcolor: [0.1, 0.1, 0.1],
            ..Default::default()
        };
        let lights = vec![SceneLight {
            kind: SceneLightKind::Point,
            origin: [0.0, 10.0, 0.0],
            color: [1.0, 0.0, 0.0],
            intensity: 1.0,
            radius: 100.0,
            ..Default::default()
        }];
        let u = LightingV1Uniforms::from_scene(&general, &lights, [0.0, 0.0, 50.0]);
        let shaded = evaluate_lighting_v1(&u, [0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 1.0]);
        assert!(
            shaded[0] > shaded[1],
            "point light should boost red channel"
        );
    }

    #[test]
    fn cull_mode_and_depth_stencil_parsers() {
        assert_eq!(parse_cull_mode(Some("nocull")), None);
        assert_eq!(parse_cull_mode(Some("front")), Some(wgpu::Face::Front));
        assert_eq!(parse_cull_mode(None), Some(wgpu::Face::Back));

        let ds = parse_depth_stencil_state(Some("disabled"), Some("disabled"));
        assert_eq!(ds.format, wgpu::TextureFormat::Depth32Float);
        assert_eq!(ds.depth_write_enabled, Some(false));
        assert_eq!(ds.depth_compare, Some(wgpu::CompareFunction::Always));
    }
}
