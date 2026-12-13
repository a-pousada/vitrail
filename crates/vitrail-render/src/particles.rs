use bytemuck::{Pod, Zeroable};
use vitrail_format::{
    ParticleDocument, ParticleEmitter, ParticleInitializer, ParticleOperator, TexSpriteFrame,
};

use crate::audio_fft::AudioSpectrumFrame;

pub const PARTICLE_WGSL: &str = include_str!("shaders/particle.wgsl");

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct ParticleVertex {
    pub position: [f32; 3],
    pub tex_coord: [f32; 2],
    pub color: [f32; 4],
}

impl ParticleVertex {
    pub const ATTRIBS: [wgpu::VertexAttribute; 3] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x2,
        2 => Float32x4,
    ];

    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBS,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct ParticleUniforms {
    pub mvp: [[f32; 4]; 4],
    pub color_tint: [f32; 4],
    pub normal_uv_scale: [f32; 2],
    pub viewport_size: [f32; 2],
    /// 0 = RGBA, 1 = RG88 (Luminance+Alpha -> rrra), 2 = R8 (Alpha -> 1,1,1,r)
    pub tex_format: u32,
    pub refract_amount: f32,
    pub overbright: f32,
    pub _pad: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct ParticleRuntimeOverrides {
    pub rate: f32,
    pub lifetime: f32,
    pub alpha: f32,
    pub count: f32,
    pub size: f32,
    pub speed: f32,
    pub color: [f32; 3],
}

impl Default for ParticleRuntimeOverrides {
    fn default() -> Self {
        Self {
            rate: 1.0,
            lifetime: 1.0,
            alpha: 1.0,
            count: 1.0,
            size: 1.0,
            speed: 1.0,
            color: [1.0, 1.0, 1.0],
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_particle_with(
    doc: &ParticleDocument,
    rng: &mut Xorshift64,
    pointer_scene: [f32; 2],
    emitter: &ParticleEmitter,
    system_origin: [f32; 3],
    system_scale: [f32; 3],
    overrides: ParticleRuntimeOverrides,
    is_trail_renderer: bool,
) -> LiveParticle {
    let cp_locked_to_pointer = doc
        .controlpoints
        .iter()
        .find(|c| c.id == emitter.controlpoint)
        .is_some_and(|cp| cp.lock_to_pointer || (cp.flags & 0x1) != 0);
    let cp_pos = resolve_control_point(
        emitter.controlpoint,
        &doc.controlpoints,
        system_origin,
        pointer_scene,
    );
    let eff_scale = if cp_locked_to_pointer {
        [1.0, 1.0, 1.0]
    } else {
        system_scale
    };
    let base_origin = [
        cp_pos[0] + emitter.origin[0] * eff_scale[0],
        cp_pos[1] + emitter.origin[1] * eff_scale[1],
        cp_pos[2] + emitter.origin[2] * eff_scale[2],
    ];

    let offset = if emitter.kind == "boxrandom" {
        let rx = rng.range_sym() * emitter.distance_max[0];
        let ry = rng.range_sym() * emitter.distance_max[1];
        let rz = rng.range_sym() * emitter.distance_max[2];
        [
            rx * emitter.directions[0] * eff_scale[0],
            ry * emitter.directions[1] * eff_scale[1],
            rz * emitter.directions[2] * eff_scale[2],
        ]
    } else {
        // sphererandom
        let angle = rng.next_f32() * std::f32::consts::TAU;
        let r_t = rng.next_f32().sqrt();
        let rad_x =
            emitter.distance_min[0] + (emitter.distance_max[0] - emitter.distance_min[0]) * r_t;
        let rad_y =
            emitter.distance_min[1] + (emitter.distance_max[1] - emitter.distance_min[1]) * r_t;
        let rad_z =
            emitter.distance_min[2] + (emitter.distance_max[2] - emitter.distance_min[2]) * r_t;
        let z_off = if emitter.directions[2].abs() > 1e-4 {
            rng.range_sym() * rad_z * emitter.directions[2] * eff_scale[2]
        } else {
            0.0
        };
        [
            angle.cos() * rad_x * emitter.directions[0] * eff_scale[0],
            angle.sin() * rad_y * emitter.directions[1] * eff_scale[1],
            z_off,
        ]
    };

    let pos = [
        base_origin[0] + offset[0],
        base_origin[1] + offset[1],
        base_origin[2] + offset[2],
    ];

    let mut lifetime = 2.0f32;
    let mut size = 24.0f32;
    let mut alpha = 1.0f32;
    let mut color = [1.0f32; 3];
    let mut vel = [0.0f32; 3];
    let mut rot = [0.0f32; 3];
    let mut ang_vel = [0.0f32; 3];

    for init in &doc.initializers {
        match init {
            ParticleInitializer::LifetimeRandom { min, max } => {
                lifetime = rng.range(*min, *max);
            }
            ParticleInitializer::SizeRandom { min, max, exponent } => {
                let t = rng.next_f32().powf(*exponent);
                size = min + (max - min) * t;
            }
            ParticleInitializer::ColorRandom { min, max } => {
                let t = rng.next_f32();
                for c in 0..3 {
                    color[c] = min[c] + (max[c] - min[c]) * t;
                }
            }
            ParticleInitializer::VelocityRandom { min, max } => {
                for c in 0..3 {
                    vel[c] += rng.range(min[c], max[c]);
                }
            }
            ParticleInitializer::RotationRandom { min, max } => {
                for c in 0..3 {
                    rot[c] = rng.range(min[c], max[c]);
                }
            }
            ParticleInitializer::AlphaRandom { min, max } => {
                alpha = rng.range(*min, *max);
            }
            ParticleInitializer::TurbulentVelocityRandom {
                speed_min,
                speed_max,
                forward,
                right,
                ..
            } => {
                let spd = rng.range(*speed_min, *speed_max);
                let ang = rng.range_sym() * std::f32::consts::FRAC_PI_2;
                let ca = ang.cos();
                let sa = ang.sin();
                for c in 0..3 {
                    vel[c] += (forward[c] * ca + right[c] * sa) * spd;
                }
            }
            ParticleInitializer::AngularVelocityRandom { min, max } => {
                for c in 0..3 {
                    ang_vel[c] = rng.range(min[c], max[c]);
                }
            }
            ParticleInitializer::Unknown(_) => {}
        }
    }

    // Sample per-particle oscillation frequencies once
    let mut osc_freq_alpha = 1.5f32;
    let mut osc_freq_size = 1.5f32;
    let mut osc_freq_pos = 1.0f32;
    for op in &doc.operators {
        match op {
            ParticleOperator::OscillateAlpha {
                frequency_min,
                frequency_max,
                ..
            } => {
                osc_freq_alpha = rng.range(*frequency_min, *frequency_max);
            }
            ParticleOperator::OscillateSize {
                frequency_min,
                frequency_max,
                ..
            } => {
                osc_freq_size = rng.range(*frequency_min, *frequency_max);
            }
            ParticleOperator::OscillatePosition {
                frequency_min,
                frequency_max,
                ..
            } => {
                osc_freq_pos = rng.range(*frequency_min, *frequency_max);
            }
            _ => {}
        }
    }

    let eff_life = (lifetime * overrides.lifetime.max(0.05)).max(0.05);
    LiveParticle {
        pos,
        vel,
        rot,
        ang_vel,
        size: size * overrides.size,
        base_size: size,
        alpha: alpha * overrides.alpha,
        base_alpha: alpha,
        color: [
            color[0] * overrides.color[0],
            color[1] * overrides.color[1],
            color[2] * overrides.color[2],
        ],
        base_color: color,
        age: 0.0,
        lifetime: eff_life,
        phase: rng.next_f32() * std::f32::consts::TAU,
        osc_freq_alpha,
        osc_freq_size,
        osc_freq_pos,
        frame_seed: rng.next_f32(),
        trail: if is_trail_renderer {
            vec![pos]
        } else {
            Vec::new()
        },
    }
}

#[derive(Debug, Clone)]
struct LiveParticle {
    pos: [f32; 3],
    vel: [f32; 3],
    rot: [f32; 3],
    ang_vel: [f32; 3],
    size: f32,
    base_size: f32,
    alpha: f32,
    base_alpha: f32,
    color: [f32; 3],
    base_color: [f32; 3],
    age: f32,
    lifetime: f32,
    phase: f32,
    osc_freq_alpha: f32,
    osc_freq_size: f32,
    osc_freq_pos: f32,
    frame_seed: f32,
    trail: Vec<[f32; 3]>,
}

pub struct ParticleSystemInstance {
    doc: ParticleDocument,
    particles: Vec<LiveParticle>,
    emitter_accum: Vec<f32>,
    instantaneous_done: Vec<bool>,
    rng: Xorshift64,
    elapsed: f32,
    pointer_scene: [f32; 2],
    has_pointer_moved: bool,
    last_pointer_scene: [f32; 2],
}

impl ParticleSystemInstance {
    pub fn new(doc: ParticleDocument, seed: u64, overrides: ParticleRuntimeOverrides) -> Self {
        Self::new_at(doc, seed, overrides, [0.0, 0.0, 0.0], [1.0, 1.0, 1.0])
    }

    pub fn new_at(
        doc: ParticleDocument,
        seed: u64,
        overrides: ParticleRuntimeOverrides,
        init_origin: [f32; 3],
        init_scale: [f32; 3],
    ) -> Self {
        let emitter_count = doc.emitters.len();
        let cap = ((doc.maxcount as f32) * overrides.count.max(0.1))
            .round()
            .clamp(1.0, 4096.0) as usize;
        let mut inst = Self {
            doc,
            particles: Vec::with_capacity(cap.min(1024)),
            emitter_accum: vec![0.0; emitter_count],
            instantaneous_done: vec![false; emitter_count],
            rng: Xorshift64::new(seed.max(1)),
            elapsed: 0.0,
            pointer_scene: [0.0, 0.0],
            has_pointer_moved: false,
            last_pointer_scene: [0.0, 0.0],
        };

        // Prewarm system if `starttime > 0`
        let prewarm = inst.doc.starttime.clamp(0.0, 10.0);
        if prewarm > 0.01 {
            let silent = AudioSpectrumFrame::default();
            let step = 1.0 / 30.0;
            let steps = (prewarm / step).ceil() as usize;
            for _ in 0..steps.min(300) {
                inst.step_scaled(
                    step,
                    init_origin,
                    init_scale,
                    [0.0, 0.0],
                    &silent,
                    overrides,
                );
            }
        }
        inst
    }

    pub fn document(&self) -> &ParticleDocument {
        &self.doc
    }

    pub fn alive_count(&self) -> usize {
        self.particles.len()
    }

    pub fn uses_pointer(&self) -> bool {
        self.doc.uses_pointer()
    }

    pub fn uses_audio(&self) -> bool {
        self.doc.uses_audio()
    }

    pub fn step(
        &mut self,
        raw_dt: f32,
        system_origin: [f32; 3],
        pointer_scene: [f32; 2],
        audio: &AudioSpectrumFrame,
        overrides: ParticleRuntimeOverrides,
    ) {
        self.step_scaled(
            raw_dt,
            system_origin,
            [1.0, 1.0, 1.0],
            pointer_scene,
            audio,
            overrides,
        );
    }

    pub fn step_scaled(
        &mut self,
        raw_dt: f32,
        system_origin: [f32; 3],
        system_scale: [f32; 3],
        pointer_scene: [f32; 2],
        audio: &AudioSpectrumFrame,
        overrides: ParticleRuntimeOverrides,
    ) {
        let dt = raw_dt.clamp(0.0, 0.05) * overrides.speed.clamp(0.0, 10.0);
        if dt <= 0.0 {
            return;
        }
        self.elapsed += dt;
        let ptr_delta = ((pointer_scene[0] - self.last_pointer_scene[0])
            .hypot(pointer_scene[1] - self.last_pointer_scene[1]))
            > 0.5;
        if ptr_delta {
            self.has_pointer_moved = true;
        }
        self.last_pointer_scene = self.pointer_scene;
        self.pointer_scene = pointer_scene;

        let max_particles = ((self.doc.maxcount as f32) * overrides.count.max(0.05))
            .round()
            .clamp(1.0, 4096.0) as usize;
        if self.particles.len() > max_particles {
            self.particles.truncate(max_particles);
        }

        let is_trail_renderer = self
            .doc
            .renderers
            .iter()
            .any(|r| r.kind == "ropetrail" || r.kind == "rope");
        let max_trail_pts = self
            .doc
            .renderers
            .iter()
            .map(|r| (r.segments as usize).clamp(4, 24))
            .max()
            .unwrap_or(8);

        // Destructure `self` to borrow `doc` immutably while mutating `particles`/`rng`,
        // avoiding per-frame `.clone()` allocations of emitters, operators, and controlpoints.
        let Self {
            doc,
            particles,
            emitter_accum,
            instantaneous_done,
            rng,
            elapsed,
            pointer_scene,
            ..
        } = self;

        // 1. Emit new particles
        for (idx, emitter) in doc.emitters.iter().enumerate() {
            let audio_scale = if emitter.audio_mode > 0 {
                let energy = audio.band_energy(emitter.audio_bounds);
                if energy < 0.03 {
                    0.0
                } else {
                    energy.clamp(0.0, 2.0)
                }
            } else {
                1.0
            };

            let mut to_spawn = 0usize;
            let mut is_instant_burst = false;
            if emitter.instantaneous > 0 && !instantaneous_done[idx] {
                instantaneous_done[idx] = true;
                is_instant_burst = true;
                to_spawn += emitter.instantaneous as usize;
            }
            let rate = emitter.rate * overrides.rate.max(0.0) * audio_scale;
            if rate > 0.0 {
                emitter_accum[idx] += rate * dt;
                let whole = emitter_accum[idx].floor() as usize;
                emitter_accum[idx] -= whole as f32;
                to_spawn += whole;
            }

            // Cap spawns per frame to avoid spikes while allowing initial bursts to populate promptly.
            let per_frame_cap = if is_instant_burst { 512 } else { 128 };
            let room = max_particles.saturating_sub(particles.len());
            let count = to_spawn.min(room).min(per_frame_cap);
            for _ in 0..count {
                let p = spawn_particle_with(
                    doc,
                    rng,
                    *pointer_scene,
                    emitter,
                    system_origin,
                    system_scale,
                    overrides,
                    is_trail_renderer,
                );
                particles.push(p);
            }
        }

        // 2. Advance & apply operators
        let operators = &doc.operators;
        let controlpoints = &doc.controlpoints;
        let elapsed = *elapsed;
        let ptr_scene = *pointer_scene;

        // 2a. Boids flocking pre-pass (neighbor-capped O(N) scan)
        for op in operators {
            if let ParticleOperator::Boids {
                radius,
                separation,
                alignment,
                cohesion,
                max_speed,
            } = op
                && particles.len() > 1
            {
                let radius = *radius;
                let max_speed = *max_speed;
                let snapshot: Vec<([f32; 3], [f32; 3])> =
                    particles.iter().map(|p| (p.pos, p.vel)).collect();
                let n = snapshot.len();
                let step = (n / 64).max(1);
                let r_sq = radius * radius;
                for (pi, p) in particles.iter_mut().enumerate() {
                    let (px, py, pz) = (p.pos[0], p.pos[1], p.pos[2]);
                    let mut sep = [0.0f32; 3];
                    let mut ali = [0.0f32; 3];
                    let mut coh = [0.0f32; 3];
                    let mut count = 0.0f32;
                    let mut j = pi % step;
                    while j < n {
                        if j != pi {
                            let (npos, nvel) = snapshot[j];
                            let dx = px - npos[0];
                            let dy = py - npos[1];
                            let dz = pz - npos[2];
                            let d2 = dx * dx + dy * dy + dz * dz;
                            if d2 > 1e-5 && d2 < r_sq {
                                let d = d2.sqrt();
                                let inv = (1.0 - d / radius) / d;
                                sep[0] += dx * inv * radius;
                                sep[1] += dy * inv * radius;
                                sep[2] += dz * inv * radius;
                                ali[0] += nvel[0];
                                ali[1] += nvel[1];
                                ali[2] += nvel[2];
                                coh[0] += npos[0];
                                coh[1] += npos[1];
                                coh[2] += npos[2];
                                count += 1.0;
                            }
                        }
                        j += step;
                    }
                    if count > 0.0 {
                        let inv_c = 1.0 / count;
                        let ax = sep[0] * separation
                            + (ali[0] * inv_c - p.vel[0]) * alignment
                            + (coh[0] * inv_c - px) * cohesion;
                        let ay = sep[1] * separation
                            + (ali[1] * inv_c - p.vel[1]) * alignment
                            + (coh[1] * inv_c - py) * cohesion;
                        let az = sep[2] * separation
                            + (ali[2] * inv_c - p.vel[2]) * alignment
                            + (coh[2] * inv_c - pz) * cohesion;
                        p.vel[0] += ax * dt;
                        p.vel[1] += ay * dt;
                        p.vel[2] += az * dt;
                        let spd = (p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1] + p.vel[2] * p.vel[2])
                            .sqrt();
                        if spd > max_speed {
                            let scale = max_speed / spd;
                            p.vel[0] *= scale;
                            p.vel[1] *= scale;
                            p.vel[2] *= scale;
                        }
                    }
                }
            }
        }

        let mut i = 0;
        while i < particles.len() {
            let p = &mut particles[i];
            p.age += dt;
            if p.age >= p.lifetime {
                particles.swap_remove(i);
                continue;
            }

            let life_t = (p.age / p.lifetime).clamp(0.0, 1.0);
            let mut alpha_mul = 1.0f32;
            let mut size_mul = 1.0f32;
            let mut color_cur = p.base_color;
            let mut has_movement = false;

            for op in operators {
                match op {
                    ParticleOperator::Movement { gravity, drag } => {
                        has_movement = true;
                        let damp = (1.0 - drag * dt).clamp(0.0, 1.0);
                        p.vel[0] = (p.vel[0] + gravity[0] * dt) * damp;
                        p.vel[1] = (p.vel[1] + gravity[1] * dt) * damp;
                        p.vel[2] = (p.vel[2] + gravity[2] * dt) * damp;
                        p.pos[0] += p.vel[0] * dt;
                        p.pos[1] += p.vel[1] * dt;
                        p.pos[2] += p.vel[2] * dt;
                    }
                    ParticleOperator::AngularMovement { force, drag } => {
                        let damp = (1.0 - drag * dt).clamp(0.0, 1.0);
                        for c in 0..3 {
                            p.ang_vel[c] = (p.ang_vel[c] + force[c] * dt) * damp;
                            p.rot[c] += p.ang_vel[c] * dt;
                        }
                    }
                    ParticleOperator::AlphaFade {
                        fade_in_time,
                        fade_out_time,
                    } => {
                        let mut f = 1.0f32;
                        if *fade_in_time > 1e-4 && life_t < *fade_in_time {
                            f *= (life_t / *fade_in_time).clamp(0.0, 1.0);
                        }
                        if *fade_out_time < 0.9999 && life_t > *fade_out_time {
                            let denom = (1.0 - *fade_out_time).max(1e-4);
                            f *= (1.0 - (life_t - *fade_out_time) / denom).clamp(0.0, 1.0);
                        }
                        alpha_mul *= f;
                    }
                    ParticleOperator::SizeChange {
                        start_time,
                        end_time,
                        start_value,
                        end_value,
                    } => {
                        let t = remap_unit(life_t, *start_time, *end_time);
                        size_mul *= start_value + (end_value - start_value) * t;
                    }
                    ParticleOperator::AlphaChange {
                        start_time,
                        end_time,
                        start_value,
                        end_value,
                    } => {
                        let t = remap_unit(life_t, *start_time, *end_time);
                        alpha_mul *= start_value + (end_value - start_value) * t;
                    }
                    ParticleOperator::ColorChange {
                        start_time,
                        end_time,
                        start_value,
                        end_value,
                    } => {
                        let t = remap_unit(life_t, *start_time, *end_time);
                        for c in 0..3 {
                            color_cur[c] = start_value[c] + (end_value[c] - start_value[c]) * t;
                        }
                    }
                    ParticleOperator::Turbulence {
                        speed_min,
                        speed_max,
                        timescale,
                        scale,
                        audio_mode,
                        audio_bounds,
                    } => {
                        let audio_mul = if *audio_mode > 0 {
                            audio.band_energy(*audio_bounds)
                        } else {
                            1.0
                        };
                        let speed = 0.5 * (speed_min + speed_max) * audio_mul;
                        let s = (*scale).max(0.0005);
                        let t = elapsed * timescale + p.phase;
                        let nx =
                            ((p.pos[0] * s + t).sin() + (p.pos[1] * s * 1.3 - t * 0.7).cos()) * 0.5;
                        let ny =
                            ((p.pos[1] * s - t * 0.9).cos() + (p.pos[0] * s * 1.1 + t).sin()) * 0.5;
                        p.vel[0] += nx * speed * dt;
                        p.vel[1] += ny * speed * dt;
                    }
                    ParticleOperator::OscillateAlpha {
                        scale_min,
                        scale_max,
                        ..
                    } => {
                        let wave = 0.5
                            + 0.5
                                * (elapsed * p.osc_freq_alpha * std::f32::consts::TAU + p.phase)
                                    .sin();
                        alpha_mul *= scale_min + (scale_max - scale_min) * wave;
                    }
                    ParticleOperator::OscillateSize {
                        scale_min,
                        scale_max,
                        ..
                    } => {
                        let wave = 0.5
                            + 0.5
                                * (elapsed * p.osc_freq_size * std::f32::consts::TAU + p.phase)
                                    .sin();
                        size_mul *= scale_min + (scale_max - scale_min) * wave;
                    }
                    ParticleOperator::OscillatePosition {
                        scale_min,
                        scale_max,
                        ..
                    } => {
                        let amp = 0.5 * (scale_min + scale_max);
                        let w = elapsed * p.osc_freq_pos * std::f32::consts::TAU + p.phase;
                        p.pos[0] += w.cos() * amp * dt;
                        p.pos[1] += w.sin() * amp * dt;
                    }
                    ParticleOperator::ControlPointAttract {
                        controlpoint,
                        origin,
                        scale,
                        threshold,
                    } => {
                        let target = resolve_control_point(
                            *controlpoint,
                            controlpoints,
                            system_origin,
                            ptr_scene,
                        );
                        let tx = target[0] + origin[0];
                        let ty = target[1] + origin[1];
                        let dx = tx - p.pos[0];
                        let dy = ty - p.pos[1];
                        let dist = dx.hypot(dy);
                        if dist > 1.0 && dist < *threshold {
                            let strength = (1.0 - dist / *threshold) * scale;
                            p.vel[0] += (dx / dist) * strength * dt;
                            p.vel[1] += (dy / dist) * strength * dt;
                        }
                    }
                    ParticleOperator::Vortex {
                        controlpoint,
                        offset,
                        distance_inner,
                        distance_outer,
                        speed_inner,
                        speed_outer,
                        audio_mode,
                        audio_bounds,
                        ..
                    } => {
                        let target = resolve_control_point(
                            *controlpoint,
                            controlpoints,
                            system_origin,
                            ptr_scene,
                        );
                        let cx = target[0] + offset[0];
                        let cy = target[1] + offset[1];
                        let dx = p.pos[0] - cx;
                        let dy = p.pos[1] - cy;
                        let dist = dx.hypot(dy);
                        if dist > 1e-3 && dist <= *distance_outer {
                            let audio_mul = if *audio_mode > 0 {
                                audio.band_energy(*audio_bounds)
                            } else {
                                1.0
                            };
                            let t = remap_unit(dist, *distance_inner, *distance_outer);
                            let spd = (speed_inner + (speed_outer - speed_inner) * t) * audio_mul;
                            // Tangent vector (-dy/dist, dx/dist)
                            p.vel[0] += (-dy / dist) * spd * dt;
                            p.vel[1] += (dx / dist) * spd * dt;
                        }
                    }
                    ParticleOperator::CapVelocity { max_speed } => {
                        let spd = (p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1] + p.vel[2] * p.vel[2])
                            .sqrt();
                        if spd > *max_speed && spd > 1e-5 {
                            let scale = *max_speed / spd;
                            p.vel[0] *= scale;
                            p.vel[1] *= scale;
                            p.vel[2] *= scale;
                        }
                    }
                    ParticleOperator::PlaneCollide {
                        normal,
                        distance,
                        bounce,
                        behavior,
                    } => {
                        let nlen =
                            (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2])
                                .sqrt()
                                .max(1e-5);
                        let n = [normal[0] / nlen, normal[1] / nlen, normal[2] / nlen];
                        let signed_d =
                            p.pos[0] * n[0] + p.pos[1] * n[1] + p.pos[2] * n[2] - *distance;
                        if signed_d < 0.0 {
                            p.pos[0] -= signed_d * n[0];
                            p.pos[1] -= signed_d * n[1];
                            p.pos[2] -= signed_d * n[2];
                            apply_collision_response(p, n, *bounce, behavior);
                        }
                    }
                    ParticleOperator::SphereCollide {
                        controlpoint,
                        origin,
                        radius,
                        bounce,
                        behavior,
                    } => {
                        let target = resolve_control_point(
                            *controlpoint,
                            controlpoints,
                            system_origin,
                            ptr_scene,
                        );
                        let cx = target[0] + origin[0];
                        let cy = target[1] + origin[1];
                        let cz = target[2] + origin[2];
                        let dx = p.pos[0] - cx;
                        let dy = p.pos[1] - cy;
                        let dz = p.pos[2] - cz;
                        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                        if dist < *radius {
                            let n = if dist > 1e-4 {
                                [dx / dist, dy / dist, dz / dist]
                            } else {
                                [0.0, 1.0, 0.0]
                            };
                            p.pos = [
                                cx + n[0] * *radius,
                                cy + n[1] * *radius,
                                cz + n[2] * *radius,
                            ];
                            apply_collision_response(p, n, *bounce, behavior);
                        }
                    }
                    ParticleOperator::BoxCollide {
                        controlpoint,
                        origin,
                        min,
                        max,
                        bounce,
                        behavior,
                    } => {
                        let target = resolve_control_point(
                            *controlpoint,
                            controlpoints,
                            system_origin,
                            ptr_scene,
                        );
                        let bmin = [
                            target[0] + origin[0] + min[0].min(max[0]),
                            target[1] + origin[1] + min[1].min(max[1]),
                            target[2] + origin[2] + min[2].min(max[2]),
                        ];
                        let bmax = [
                            target[0] + origin[0] + min[0].max(max[0]),
                            target[1] + origin[1] + min[1].max(max[1]),
                            target[2] + origin[2] + min[2].max(max[2]),
                        ];
                        if p.pos[0] > bmin[0]
                            && p.pos[0] < bmax[0]
                            && p.pos[1] > bmin[1]
                            && p.pos[1] < bmax[1]
                            && p.pos[2] > bmin[2]
                            && p.pos[2] < bmax[2]
                        {
                            let d_left = p.pos[0] - bmin[0];
                            let d_right = bmax[0] - p.pos[0];
                            let d_bot = p.pos[1] - bmin[1];
                            let d_top = bmax[1] - p.pos[1];
                            let d_near = p.pos[2] - bmin[2];
                            let d_far = bmax[2] - p.pos[2];
                            let (n, axis, val) = [
                                ([-1.0, 0.0, 0.0], 0usize, bmin[0], d_left),
                                ([1.0, 0.0, 0.0], 0usize, bmax[0], d_right),
                                ([0.0, -1.0, 0.0], 1usize, bmin[1], d_bot),
                                ([0.0, 1.0, 0.0], 1usize, bmax[1], d_top),
                                ([0.0, 0.0, -1.0], 2usize, bmin[2], d_near),
                                ([0.0, 0.0, 1.0], 2usize, bmax[2], d_far),
                            ]
                            .into_iter()
                            .min_by(|a, b| a.3.total_cmp(&b.3))
                            .map(|(n, ax, v, _)| (n, ax, v))
                            .unwrap_or(([0.0, 1.0, 0.0], 1, bmax[1]));
                            p.pos[axis] = val;
                            apply_collision_response(p, n, *bounce, behavior);
                        }
                    }
                    ParticleOperator::Boids { .. } | ParticleOperator::Unknown(_) => {}
                }
            }

            if !has_movement {
                p.pos[0] += p.vel[0] * dt;
                p.pos[1] += p.vel[1] * dt;
                p.pos[2] += p.vel[2] * dt;
            }

            p.alpha = (p.base_alpha * alpha_mul * overrides.alpha).clamp(0.0, 1.0);
            p.size = (p.base_size * size_mul * overrides.size).max(0.5);
            p.color = [
                color_cur[0] * overrides.color[0],
                color_cur[1] * overrides.color[1],
                color_cur[2] * overrides.color[2],
            ];

            if is_trail_renderer {
                let need_push = p
                    .trail
                    .last()
                    .map(|last| (last[0] - p.pos[0]).hypot(last[1] - p.pos[1]) > 2.0)
                    .unwrap_or(true);
                if need_push {
                    p.trail.push(p.pos);
                    if p.trail.len() > max_trail_pts {
                        p.trail.remove(0);
                    }
                }
            }

            i += 1;
        }
    }

    /// Appends batched triangle vertices in scene coordinates for all live particles.
    pub fn build_vertices(
        &self,
        sprite_frames: &[TexSpriteFrame],
        atlas_size: [u32; 2],
        out: &mut Vec<ParticleVertex>,
    ) {
        self.build_vertices_scaled(sprite_frames, atlas_size, [1.0, 1.0, 1.0], [0.0, 0.0], out);
    }

    /// Appends batched triangle vertices in scene coordinates with layer scale and optional
    /// 3D perspective depth scaling (`doc.flags & 0x4`).
    pub fn build_vertices_scaled(
        &self,
        sprite_frames: &[TexSpriteFrame],
        atlas_size: [u32; 2],
        system_scale: [f32; 3],
        ortho_size: [f32; 2],
        out: &mut Vec<ParticleVertex>,
    ) {
        out.clear();
        if self.particles.is_empty() {
            return;
        }
        let sx = system_scale[0].abs();
        let sy = system_scale[1].abs();
        if sx < 1e-4 || sy < 1e-4 {
            return;
        }
        let avg_scale = 0.5 * (sx + sy);
        let perspective = (self.doc.flags & 0x4) != 0 && ortho_size[0] > 1.0 && ortho_size[1] > 1.0;
        let cam_z = ortho_size[1] * 1.072; // ~50 deg vertical FOV
        let center_x = ortho_size[0] * 0.5;
        let center_y = ortho_size[1] * 0.5;
        let project_point = |pos: [f32; 3]| -> ([f32; 3], f32) {
            if !perspective || pos[2].abs() < 1e-3 {
                return (pos, 1.0);
            }
            let depth_scale = (cam_z / (cam_z - pos[2]).max(cam_z * 0.45)).clamp(0.45, 2.2);
            let px = center_x + (pos[0] - center_x) * depth_scale;
            let py = center_y + (pos[1] - center_y) * depth_scale;
            ([px, py, pos[2]], depth_scale)
        };
        let renderer = self.doc.renderers.first();
        let kind = renderer.map(|r| r.kind.as_str()).unwrap_or("sprite");

        match kind {
            "spritetrail" => {
                let len_scale = renderer.map(|r| r.length).unwrap_or(0.05).max(0.005);
                let max_len = renderer.map(|r| r.max_length).unwrap_or(100.0).max(1.0);
                let min_len = renderer.map(|r| r.min_length).unwrap_or(0.0).max(0.0);
                for p in &self.particles {
                    let uv = particle_uv(p, sprite_frames, atlas_size, self.doc.sequencemultiplier);
                    let col = [p.color[0], p.color[1], p.color[2], p.alpha];
                    let (head, dscale) = project_point(p.pos);
                    let speed = p.vel[0].hypot(p.vel[1]);
                    let half_w = p.size * 0.5 * avg_scale * dscale;
                    let lo_len = (min_len * avg_scale * dscale).max(half_w * 2.0);
                    let hi_len = (max_len * avg_scale * dscale).max(lo_len);
                    let trail_len = (speed * len_scale * avg_scale * dscale).clamp(lo_len, hi_len);
                    let (dx, dy) = if speed > 1e-3 {
                        (p.vel[0] / speed, p.vel[1] / speed)
                    } else {
                        (0.0, 1.0)
                    };
                    let px = -dy * half_w;
                    let py = dx * half_w;
                    let tail = [head[0] - dx * trail_len, head[1] - dy * trail_len, head[2]];
                    push_quad_corners(
                        out,
                        [head[0] - px, head[1] - py, head[2]],
                        [head[0] + px, head[1] + py, head[2]],
                        [tail[0] + px, tail[1] + py, tail[2]],
                        [tail[0] - px, tail[1] - py, tail[2]],
                        uv,
                        col,
                    );
                }
            }
            "rope" => {
                // Connect particles sequentially as a continuous ribbon, with optional Catmull-Rom subdivision.
                let n = self.particles.len();
                if n < 2 {
                    return;
                }
                let subdiv = renderer.map(|r| r.subdivision).unwrap_or(1).clamp(1, 8) as usize;
                for idx in 0..(n - 1) {
                    let p0 = &self.particles[idx.saturating_sub(1)];
                    let a = &self.particles[idx];
                    let b = &self.particles[idx + 1];
                    let p3 = &self.particles[(idx + 2).min(n - 1)];
                    let uv = particle_uv(a, sprite_frames, atlas_size, self.doc.sequencemultiplier);
                    for s in 0..subdiv {
                        let t0 = s as f32 / subdiv as f32;
                        let t1 = (s + 1) as f32 / subdiv as f32;
                        let pos_a = if subdiv == 1 {
                            a.pos
                        } else {
                            catmull_rom_vec3(p0.pos, a.pos, b.pos, p3.pos, t0)
                        };
                        let pos_b = if subdiv == 1 {
                            b.pos
                        } else {
                            catmull_rom_vec3(p0.pos, a.pos, b.pos, p3.pos, t1)
                        };
                        let dx = pos_b[0] - pos_a[0];
                        let dy = pos_b[1] - pos_a[1];
                        let len = dx.hypot(dy).max(1e-4);
                        let nx = -dy / len;
                        let ny = dx / len;
                        let ha = (a.size + (b.size - a.size) * t0) * 0.5;
                        let hb = (a.size + (b.size - a.size) * t1) * 0.5;
                        let col_a = lerp_rgba(
                            [a.color[0], a.color[1], a.color[2], a.alpha],
                            [b.color[0], b.color[1], b.color[2], b.alpha],
                            t0,
                        );
                        let col_b = lerp_rgba(
                            [a.color[0], a.color[1], a.color[2], a.alpha],
                            [b.color[0], b.color[1], b.color[2], b.alpha],
                            t1,
                        );
                        push_ribbon_segment(
                            out,
                            [pos_a[0] - nx * ha, pos_a[1] - ny * ha, pos_a[2]],
                            [pos_a[0] + nx * ha, pos_a[1] + ny * ha, pos_a[2]],
                            [pos_b[0] + nx * hb, pos_b[1] + ny * hb, pos_b[2]],
                            [pos_b[0] - nx * hb, pos_b[1] - ny * hb, pos_b[2]],
                            uv,
                            col_a,
                            col_b,
                        );
                    }
                }
            }
            "ropetrail" => {
                let subdiv = renderer.map(|r| r.subdivision).unwrap_or(1).clamp(1, 8) as usize;
                for p in &self.particles {
                    if p.trail.len() < 2 {
                        let (proj_pos, dscale) = project_point(p.pos);
                        emit_sprite_quad(
                            out,
                            p,
                            proj_pos,
                            [sx * dscale, sy * dscale],
                            sprite_frames,
                            atlas_size,
                            self.doc.sequencemultiplier,
                        );
                        continue;
                    }
                    let uv = particle_uv(p, sprite_frames, atlas_size, self.doc.sequencemultiplier);
                    let n = p.trail.len();
                    for seg in 0..(n - 1) {
                        let p0 = p.trail[seg.saturating_sub(1)];
                        let a = p.trail[seg];
                        let b = p.trail[seg + 1];
                        let p3 = p.trail[(seg + 2).min(n - 1)];
                        for s in 0..subdiv {
                            let u0 = s as f32 / subdiv as f32;
                            let u1 = (s + 1) as f32 / subdiv as f32;
                            let pos_a = if subdiv == 1 {
                                a
                            } else {
                                catmull_rom_vec3(p0, a, b, p3, u0)
                            };
                            let pos_b = if subdiv == 1 {
                                b
                            } else {
                                catmull_rom_vec3(p0, a, b, p3, u1)
                            };
                            let dx = pos_b[0] - pos_a[0];
                            let dy = pos_b[1] - pos_a[1];
                            let len = dx.hypot(dy).max(1e-4);
                            let nx = -dy / len;
                            let ny = dx / len;
                            let ta = (seg as f32 + u0) / (n - 1) as f32;
                            let tb = (seg as f32 + u1) / (n - 1) as f32;
                            let ha = p.size * 0.5 * (0.2 + 0.8 * ta);
                            let hb = p.size * 0.5 * (0.2 + 0.8 * tb);
                            let col_a = [p.color[0], p.color[1], p.color[2], p.alpha * ta];
                            let col_b = [p.color[0], p.color[1], p.color[2], p.alpha * tb];
                            push_ribbon_segment(
                                out,
                                [pos_a[0] - nx * ha, pos_a[1] - ny * ha, pos_a[2]],
                                [pos_a[0] + nx * ha, pos_a[1] + ny * ha, pos_a[2]],
                                [pos_b[0] + nx * hb, pos_b[1] + ny * hb, pos_b[2]],
                                [pos_b[0] - nx * hb, pos_b[1] - ny * hb, pos_b[2]],
                                uv,
                                col_a,
                                col_b,
                            );
                        }
                    }
                }
            }
            _ => {
                // Default `sprite` quad renderer
                for p in &self.particles {
                    let (proj_pos, dscale) = project_point(p.pos);
                    emit_sprite_quad(
                        out,
                        p,
                        proj_pos,
                        [sx * dscale, sy * dscale],
                        sprite_frames,
                        atlas_size,
                        self.doc.sequencemultiplier,
                    );
                }
            }
        }
    }
}

fn emit_sprite_quad(
    out: &mut Vec<ParticleVertex>,
    p: &LiveParticle,
    pos: [f32; 3],
    quad_scale: [f32; 2],
    sprite_frames: &[TexSpriteFrame],
    atlas_size: [u32; 2],
    seq_mul: f32,
) {
    let half_x = p.size * 0.5 * quad_scale[0];
    let half_y = p.size * 0.5 * quad_scale[1];
    let (s, c) = p.rot[2].sin_cos();
    let rx = c * half_x;
    let ry = s * half_x;
    let ux = -s * half_y;
    let uy = c * half_y;
    let uv = particle_uv(p, sprite_frames, atlas_size, seq_mul);
    let col = [p.color[0], p.color[1], p.color[2], p.alpha];
    let z = pos[2];
    push_quad_corners(
        out,
        [pos[0] - rx - ux, pos[1] - ry - uy, z],
        [pos[0] + rx - ux, pos[1] + ry - uy, z],
        [pos[0] + rx + ux, pos[1] + ry + uy, z],
        [pos[0] - rx + ux, pos[1] - ry + uy, z],
        uv,
        col,
    );
}

fn push_quad_corners(
    out: &mut Vec<ParticleVertex>,
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    uv: [f32; 4], // [u0, v0, u1, v1]
    color: [f32; 4],
) {
    let v0 = ParticleVertex {
        position: p0,
        tex_coord: [uv[0], uv[3]],
        color,
    };
    let v1 = ParticleVertex {
        position: p1,
        tex_coord: [uv[2], uv[3]],
        color,
    };
    let v2 = ParticleVertex {
        position: p2,
        tex_coord: [uv[2], uv[1]],
        color,
    };
    let v3 = ParticleVertex {
        position: p3,
        tex_coord: [uv[0], uv[1]],
        color,
    };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

#[allow(clippy::too_many_arguments)]
fn push_ribbon_segment(
    out: &mut Vec<ParticleVertex>,
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    uv: [f32; 4],
    col_a: [f32; 4],
    col_b: [f32; 4],
) {
    let v0 = ParticleVertex {
        position: p0,
        tex_coord: [uv[0], uv[3]],
        color: col_a,
    };
    let v1 = ParticleVertex {
        position: p1,
        tex_coord: [uv[2], uv[3]],
        color: col_a,
    };
    let v2 = ParticleVertex {
        position: p2,
        tex_coord: [uv[2], uv[1]],
        color: col_b,
    };
    let v3 = ParticleVertex {
        position: p3,
        tex_coord: [uv[0], uv[1]],
        color: col_b,
    };
    out.extend_from_slice(&[v0, v1, v2, v0, v2, v3]);
}

fn particle_uv(
    p: &LiveParticle,
    sprite_frames: &[TexSpriteFrame],
    atlas_size: [u32; 2],
    seq_mul: f32,
) -> [f32; 4] {
    if sprite_frames.is_empty() || atlas_size[0] == 0 || atlas_size[1] == 0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let life_t = (p.age / p.lifetime).clamp(0.0, 0.9999);
    let idx = if seq_mul > 0.0 {
        ((life_t * seq_mul * sprite_frames.len() as f32).floor() as usize) % sprite_frames.len()
    } else {
        ((p.frame_seed * sprite_frames.len() as f32).floor() as usize) % sprite_frames.len()
    };
    let f = &sprite_frames[idx];
    let aw = atlas_size[0] as f32;
    let ah = atlas_size[1] as f32;
    let u0 = (f.x / aw).clamp(0.0, 1.0);
    let v0 = (f.y / ah).clamp(0.0, 1.0);
    let u1 = ((f.x + f.width.abs()) / aw).clamp(0.0, 1.0);
    let v1 = ((f.y + f.height.abs()) / ah).clamp(0.0, 1.0);
    if (u1 - u0).abs() < 1e-4 || (v1 - v0).abs() < 1e-4 {
        [0.0, 0.0, 1.0, 1.0]
    } else {
        [u0, v0, u1, v1]
    }
}

fn resolve_control_point(
    id: i32,
    cps: &[vitrail_format::ParticleControlPoint],
    system_origin: [f32; 3],
    pointer_scene: [f32; 2],
) -> [f32; 3] {
    if let Some(cp) = cps.iter().find(|c| c.id == id) {
        if cp.lock_to_pointer || (cp.flags & 0x1) != 0 {
            return [
                pointer_scene[0] + cp.offset[0],
                pointer_scene[1] + cp.offset[1],
                system_origin[2] + cp.offset[2],
            ];
        }
        return [
            system_origin[0] + cp.offset[0],
            system_origin[1] + cp.offset[1],
            system_origin[2] + cp.offset[2],
        ];
    }
    system_origin
}

fn apply_collision_response(p: &mut LiveParticle, normal: [f32; 3], bounce: f32, behavior: &str) {
    match behavior {
        "kill" => {
            p.age = p.lifetime;
        }
        "stop" => {
            p.vel = [0.0; 3];
        }
        _ => {
            let vn = p.vel[0] * normal[0] + p.vel[1] * normal[1] + p.vel[2] * normal[2];
            if vn < 0.0 {
                let factor = (1.0 + bounce) * vn;
                p.vel[0] -= factor * normal[0];
                p.vel[1] -= factor * normal[1];
                p.vel[2] -= factor * normal[2];
            }
        }
    }
}

fn catmull_rom_vec3(p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], t: f32) -> [f32; 3] {
    let t2 = t * t;
    let t3 = t2 * t;
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        out[c] = 0.5
            * ((2.0 * p1[c])
                + (-p0[c] + p2[c]) * t
                + (2.0 * p0[c] - 5.0 * p1[c] + 4.0 * p2[c] - p3[c]) * t2
                + (-p0[c] + 3.0 * p1[c] - 3.0 * p2[c] + p3[c]) * t3);
    }
    out
}

fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

fn remap_unit(v: f32, lo: f32, hi: f32) -> f32 {
    if hi <= lo + 1e-5 {
        if v >= hi { 1.0 } else { 0.0 }
    } else {
        ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
    }
}

struct Xorshift64(u64);

impl Xorshift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn range(&mut self, min: f32, max: f32) -> f32 {
        let (a, b) = if min <= max { (min, max) } else { (max, min) };
        a + (b - a) * self.next_f32()
    }

    fn range_sym(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }
}

/// Generates a 64x64 RGBA8 soft radial glow texture for textureless particle materials.
pub fn generate_soft_radial_glow_rgba(size: u32) -> Vec<u8> {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let half = (size as f32 - 1.0) * 0.5;
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 - half) / half;
            let ny = (y as f32 - half) / half;
            let r = (nx * nx + ny * ny).sqrt().min(1.0);
            let falloff = (1.0 - r * r).powf(2.0);
            let a = (falloff * 255.0).round().clamp(0.0, 255.0) as u8;
            let idx = ((y * size + x) * 4) as usize;
            data[idx] = 255;
            data[idx + 1] = 255;
            data[idx + 2] = 255;
            data[idx + 3] = a;
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulates_prewarm_and_emits_sprite_vertices() {
        let doc = ParticleDocument::from_json_str(
            r#"{
                "material": "materials/p.json",
                "maxcount": 64,
                "starttime": 1.0,
                "emitter": [{ "name": "sphererandom", "rate": 20, "distancemax": 32 }],
                "initializer": [
                    { "name": "lifetimerandom", "min": 1.0, "max": 2.0 },
                    { "name": "sizerandom", "min": 10, "max": 20 }
                ],
                "operator": [
                    { "name": "movement", "gravity": "0 -10 0", "drag": 0.1 },
                    { "name": "alphafade", "fadeintime": 0.2, "fadeouttime": 0.8 }
                ],
                "renderer": [{ "name": "sprite" }]
            }"#,
        )
        .unwrap();

        let inst = ParticleSystemInstance::new(doc, 1234, ParticleRuntimeOverrides::default());
        assert!(inst.alive_count() > 5, "prewarm should populate particles");

        let mut verts = Vec::new();
        inst.build_vertices(&[], [0, 0], &mut verts);
        assert_eq!(verts.len(), inst.alive_count() * 6);
    }

    #[test]
    fn audio_gated_emitter_spawns_only_with_audio() {
        let doc = ParticleDocument::from_json_str(
            r#"{
                "maxcount": 64,
                "emitter": [{
                    "name": "sphererandom",
                    "rate": 60,
                    "audioprocessingmode": 1,
                    "audioprocessingbounds": "0.0 0.5"
                }],
                "initializer": [{ "name": "lifetimerandom", "min": 2.0, "max": 2.0 }]
            }"#,
        )
        .unwrap();

        let mut inst = ParticleSystemInstance::new(doc, 42, ParticleRuntimeOverrides::default());
        let silent = AudioSpectrumFrame::default();
        inst.step(
            0.05,
            [0.0; 3],
            [0.0; 2],
            &silent,
            ParticleRuntimeOverrides::default(),
        );
        assert_eq!(inst.alive_count(), 0);

        let mut loud = AudioSpectrumFrame::default();
        loud.left64.fill(0.9);
        loud.right64.fill(0.9);
        inst.step(
            0.05,
            [0.0; 3],
            [0.0; 2],
            &loud,
            ParticleRuntimeOverrides::default(),
        );
        assert!(inst.alive_count() > 0);
    }

    #[test]
    fn lock_to_pointer_spawns_at_cursor() {
        let doc = ParticleDocument::from_json_str(
            r#"{
                "maxcount": 16,
                "emitter": [{ "name": "sphererandom", "rate": 100, "distancemax": 0, "controlpoint": 0 }],
                "initializer": [{ "name": "lifetimerandom", "min": 1.0, "max": 1.0 }],
                "controlpoint": [{ "id": 0, "flags": 1, "locktopointer": true }],
                "renderer": [{ "name": "spritetrail", "length": 0.1, "maxlength": 50 }]
            }"#,
        )
        .unwrap();

        let mut inst = ParticleSystemInstance::new(doc, 7, ParticleRuntimeOverrides::default());
        assert!(inst.uses_pointer());
        let silent = AudioSpectrumFrame::default();
        inst.step(
            0.05,
            [0.0, 0.0, 0.0],
            [500.0, 300.0],
            &silent,
            ParticleRuntimeOverrides::default(),
        );
        assert!(inst.alive_count() > 0);
        assert!((inst.particles[0].pos[0] - 500.0).abs() < 1e-3);
        assert!((inst.particles[0].pos[1] - 300.0).abs() < 1e-3);
    }

    #[test]
    fn spritetrail_does_not_panic_when_particle_size_exceeds_maxlength() {
        let doc = ParticleDocument::from_json_str(
            r#"{
                "maxcount": 4,
                "emitter": [{ "name": "sphererandom", "instantaneous": 2, "rate": 0 }],
                "initializer": [
                    { "name": "lifetimerandom", "min": 2.0, "max": 2.0 },
                    { "name": "sizerandom", "min": 150.0, "max": 160.0 }
                ],
                "renderer": [{ "name": "spritetrail", "length": 0.1, "maxlength": 100.0 }]
            }"#,
        )
        .unwrap();

        let mut inst = ParticleSystemInstance::new(doc, 9, ParticleRuntimeOverrides::default());
        inst.step(
            0.016,
            [0.0; 3],
            [0.0; 2],
            &AudioSpectrumFrame::default(),
            ParticleRuntimeOverrides::default(),
        );
        let mut verts = Vec::new();
        inst.build_vertices(&[], [0, 0], &mut verts);
        assert_eq!(verts.len(), inst.alive_count() * 6);
    }

    #[test]
    fn capvelocity_plane_collide_boids_and_catmull_rom_rope() {
        let doc = ParticleDocument::from_json_str(
            r#"{
                "maxcount": 8,
                "emitter": [{ "name": "sphererandom", "instantaneous": 2, "rate": 0, "distancemax": 5 }],
                "initializer": [
                    { "name": "lifetimerandom", "min": 5.0, "max": 5.0 },
                    { "name": "velocityrandom", "min": "500 -300 0", "max": "500 -300 0" }
                ],
                "operator": [
                    { "name": "movement", "gravity": "0 0 0", "drag": 0.0 },
                    { "name": "capvelocity", "maxspeed": 100.0 },
                    { "name": "boids", "radius": 80.0, "separation": 5.0, "alignment": 0.0, "cohesion": 0.0, "maxspeed": 100.0 },
                    { "name": "planecollide", "plane": "0 1 0", "distance": 0.0, "bounce": 0.5, "behavior": "bounce" }
                ],
                "renderer": [{ "name": "rope", "subdivision": 4 }]
            }"#,
        )
        .unwrap();

        let mut inst = ParticleSystemInstance::new(doc, 11, ParticleRuntimeOverrides::default());
        inst.step(
            0.05,
            [0.0, 1.0, 0.0],
            [0.0; 2],
            &AudioSpectrumFrame::default(),
            ParticleRuntimeOverrides::default(),
        );
        assert_eq!(inst.alive_count(), 2);
        for p in &inst.particles {
            let spd = (p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1] + p.vel[2] * p.vel[2]).sqrt();
            assert!(spd <= 100.5, "expected capped speed <= 100, got {spd}");
            assert!(p.pos[1] >= -1e-4, "expected particle above y=0 plane");
        }
        let mut verts = Vec::new();
        inst.build_vertices(&[], [0, 0], &mut verts);
        // 2 particles => 1 rope segment * 4 Catmull-Rom subdivisions * 6 vertices = 24
        assert_eq!(verts.len(), 24);
        assert_eq!(std::mem::size_of::<ParticleUniforms>(), 112);
    }

    #[test]
    fn prewarm_and_sprite_quads_respect_origin_scale_and_perspective() {
        let doc = ParticleDocument::from_json_str(
            r#"{
                "maxcount": 16,
                "starttime": 0.5,
                "flags": 7,
                "emitter": [{
                    "name": "boxrandom",
                    "rate": 40,
                    "distancemax": "100 100 0"
                }],
                "initializer": [
                    { "name": "lifetimerandom", "min": 2.0, "max": 2.0 },
                    { "name": "sizerandom", "min": 40.0, "max": 40.0 }
                ],
                "renderer": [{ "name": "sprite" }]
            }"#,
        )
        .unwrap();

        let origin = [1800.0, 1400.0, 0.0];
        let scale = [0.5, 0.25, 1.0];
        let inst = ParticleSystemInstance::new_at(
            doc,
            99,
            ParticleRuntimeOverrides::default(),
            origin,
            scale,
        );
        assert!(inst.alive_count() > 0);
        for p in &inst.particles {
            assert!(
                (p.pos[0] - origin[0]).abs() <= 50.1,
                "x offset should be scaled by 0.5, got {}",
                p.pos[0]
            );
            assert!(
                (p.pos[1] - origin[1]).abs() <= 25.1,
                "y offset should be scaled by 0.25, got {}",
                p.pos[1]
            );
        }

        let mut verts = Vec::new();
        inst.build_vertices_scaled(&[], [0, 0], scale, [3840.0, 2160.0], &mut verts);
        assert_eq!(verts.len(), inst.alive_count() * 6);
        let q = &verts[0..6];
        let w = (q[1].position[0] - q[0].position[0]).abs();
        let h = (q[2].position[1] - q[1].position[1]).abs();
        assert!((w - 20.0).abs() < 1e-3, "expected width 40*0.5=20, got {w}");
        assert!(
            (h - 10.0).abs() < 1e-3,
            "expected height 40*0.25=10, got {h}"
        );
    }

    #[test]
    fn particle_wgsl_passes_naga_validation() {
        let module =
            naga::front::wgsl::parse_str(PARTICLE_WGSL).expect("PARTICLE_WGSL should parse");
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("PARTICLE_WGSL should pass naga validation");
    }
}
