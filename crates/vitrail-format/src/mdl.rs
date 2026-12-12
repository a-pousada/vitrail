use thiserror::Error;

#[derive(Debug, Error)]
pub enum MdlError {
    #[error("MDL data too short or truncated at offset {0}")]
    Truncated(usize),
    #[error("invalid MDL magic header (expected MDLV00xx)")]
    InvalidMagic,
    #[error("unsupported vertex format 0x{0:08x} (byte len {1})")]
    UnsupportedVertexFormat(u32, usize),
    #[error("invalid MDL section structure: {0}")]
    InvalidSection(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MdlVertex {
    pub pos: [f32; 3],
    pub bone_indices: [u32; 4],
    pub bone_weights: [f32; 4],
    pub uv: [f32; 2],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlBlendShape {
    pub name: String,
    pub deltas: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlBone {
    pub name: String,
    pub bone_type: u32,
    pub parent_idx: i32,
    pub bind_local: [f32; 16],
    pub inv_world_bind: [f32; 16],
    pub bind_pos: [f32; 3],
    pub bind_ang: [f32; 3],
    pub bind_scl: [f32; 3],
    pub ik: String,
}

/// Reusable scratch buffers for zero-allocation per-frame puppet skinning.
#[derive(Debug, Default, Clone)]
pub struct MdlEvalScratch {
    pub active_anims: Vec<(usize, f32, f32, bool)>,
    pub local_mats: Vec<[f32; 16]>,
    pub world_anim: Vec<[f32; 16]>,
    pub world_state: Vec<u8>,
    pub skin_mats: Vec<[f32; 16]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdlAnimMode {
    Loop,
    Mirror,
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MdlKeyframe {
    pub pos: [f32; 3],
    pub angles: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlAnimTrack {
    pub flags: u32,
    pub frames: Vec<MdlKeyframe>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlAnimation {
    pub id: u32,
    pub name: String,
    pub mode: MdlAnimMode,
    pub fps: f32,
    pub frame_count: u32,
    pub tracks: Vec<MdlAnimTrack>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MdlAnimPlayback {
    pub anim_id: u32,
    pub rate: f32,
    pub blend: f32,
    pub additive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlAttachment {
    pub name: String,
    pub bone_idx: usize,
    pub local_mat: [f32; 16],
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedAttachment {
    pub name: String,
    pub pos: [f32; 3],
    pub angle_z: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MdlMesh {
    pub magic: String,
    pub material: String,
    pub vertex_format: u32,
    pub vertices: Vec<MdlVertex>,
    pub indices: Vec<u16>,
    pub bones: Vec<MdlBone>,
    pub attachments: Vec<MdlAttachment>,
    pub animations: Vec<MdlAnimation>,
    pub blend_shapes: Vec<MdlBlendShape>,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], MdlError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(MdlError::Truncated(self.pos))?;
        if end > self.data.len() {
            return Err(MdlError::Truncated(self.pos));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, MdlError> {
        let b = self.read_bytes(1)?;
        Ok(b[0])
    }

    fn read_u16(&mut self) -> Result<u16, MdlError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, MdlError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, MdlError> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32(&mut self) -> Result<f32, MdlError> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_cstr(&mut self) -> Result<String, MdlError> {
        let start = self.pos;
        let rel_nul = self.data[start..]
            .iter()
            .position(|&b| b == 0)
            .ok_or(MdlError::Truncated(start))?;
        let s = String::from_utf8_lossy(&self.data[start..start + rel_nul]).into_owned();
        self.pos = start + rel_nul + 1;
        Ok(s)
    }

    fn find_magic_from(&self, start: usize, prefix: &[u8]) -> Option<usize> {
        if start >= self.data.len() || prefix.is_empty() {
            return None;
        }
        self.data[start..]
            .windows(prefix.len())
            .position(|w| w == prefix)
            .map(|rel| start + rel)
    }
}

impl MdlMesh {
    pub fn from_bytes(data: &[u8]) -> Result<Self, MdlError> {
        if data.len() < 9 || &data[..6] != b"MDLV00" {
            return Err(MdlError::InvalidMagic);
        }
        let mut cur = Cursor::new(data);
        let magic = cur.read_cstr()?;
        if !magic.starts_with("MDLV00") {
            return Err(MdlError::InvalidMagic);
        }

        let mdlv_version = magic
            .strip_prefix("MDLV")
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or(MdlError::InvalidMagic)?;

        // 3 header u32s
        let h0 = cur.read_u32()?;
        let _h1 = cur.read_u32()?;
        let _h2 = cur.read_u32()?;

        let material = cur.read_cstr()?;

        let vertex_format = if mdlv_version <= 14 {
            let _submesh_flags = cur.read_u32()?;
            h0
        } else if mdlv_version <= 16 {
            let _submesh_flags = cur.read_u32()?;
            cur.read_u32()?
        } else {
            // MDLV0017..MDLV0023: submesh_flags + 6-float AABB (7 u32s)
            for _ in 0..7 {
                let _ = cur.read_u32()?;
            }
            cur.read_u32()?
        };

        let vertex_byte_len = cur.read_u32()? as usize;
        let vb_bytes = cur.read_bytes(vertex_byte_len)?;

        let vertices = decode_vertices(vertex_format, vb_bytes)?;

        let index_byte_len = cur.read_u32()? as usize;
        if !index_byte_len.is_multiple_of(2) {
            return Err(MdlError::InvalidSection(format!(
                "odd index byte length {index_byte_len}"
            )));
        }
        let ib_bytes = cur.read_bytes(index_byte_len)?;
        let idx_count = index_byte_len / 2;
        let mut indices = Vec::with_capacity(idx_count);
        for &[b0, b1] in ib_bytes.as_chunks::<2>().0 {
            indices.push(u16::from_le_bytes([b0, b1]));
        }
        let ib_end = cur.pos;

        // Parse optional MDLS skeleton section
        let mut bones = Vec::new();
        let mut mdls_end = ib_end;
        if let Some(mdls_pos) = cur.find_magic_from(ib_end, b"MDLS00") {
            cur.pos = mdls_pos;
            let _sec_magic = cur.read_cstr()?;
            let _end_off = cur.read_u32()?;
            let num_bones = cur.read_u32()? as usize;
            if num_bones > cur.remaining() / 14 {
                return Err(MdlError::InvalidSection(format!(
                    "bone count {num_bones} exceeds remaining bytes {}",
                    cur.remaining()
                )));
            }
            bones.reserve(num_bones);
            for _ in 0..num_bones {
                let name = cur.read_cstr()?;
                let bone_type = cur.read_u32()?;
                let parent_idx = cur.read_i32()?;
                let mat_size = cur.read_u32()? as usize;
                let mut bind_local = MAT4_IDENTITY;
                if mat_size == 64 {
                    for slot in &mut bind_local {
                        *slot = cur.read_f32()?;
                    }
                } else {
                    let _ = cur.read_bytes(mat_size)?;
                }
                let ik = cur.read_cstr()?;
                bones.push(MdlBone {
                    name,
                    bone_type,
                    parent_idx,
                    bind_local,
                    inv_world_bind: MAT4_IDENTITY,
                    bind_pos: [0.0; 3],
                    bind_ang: [0.0; 3],
                    bind_scl: [1.0; 3],
                    ik,
                });
            }
            compute_inv_world_binds(&mut bones);
            mdls_end = cur.pos;
        }

        // Parse optional MDAT attachment section (between MDLS and MDLA)
        let mut attachments = Vec::new();
        let mut mdat_end = mdls_end;
        if let Some(mdat_pos) = cur.find_magic_from(mdls_end, b"MDAT00") {
            cur.pos = mdat_pos;
            let _sec_magic = cur.read_cstr()?;
            let end_off = cur.read_u32()? as usize;
            let count = cur.read_u16()? as usize;
            if count <= cur.remaining() / 67 {
                attachments.reserve(count);
                for _ in 0..count {
                    let bone_idx = cur.read_u16()? as usize;
                    let name = cur.read_cstr()?;
                    let mut local_mat = MAT4_IDENTITY;
                    for slot in &mut local_mat {
                        *slot = cur.read_f32()?;
                    }
                    attachments.push(MdlAttachment {
                        name,
                        bone_idx,
                        local_mat,
                    });
                }
            }
            mdat_end = cur.pos.max(end_off.min(data.len()));
        }

        // Parse optional MDLA animation section
        let mut animations = Vec::new();
        if let Some(mdla_pos) = cur.find_magic_from(mdat_end, b"MDLA00") {
            cur.pos = mdla_pos;
            let sec_magic = cur.read_cstr()?;
            let mdla_version = sec_magic
                .strip_prefix("MDLA")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(6);
            let raw_end_off = cur.read_u32()? as usize;
            let mdla_end = if raw_end_off >= cur.pos && raw_end_off <= data.len() {
                raw_end_off
            } else {
                data.len()
            };
            let num_anims = cur.read_u32()? as usize;
            let mdla_rem = mdla_end.saturating_sub(cur.pos);
            if num_anims > mdla_rem / 26 {
                return Err(MdlError::InvalidSection(format!(
                    "animation count {num_anims} exceeds remaining bytes {mdla_rem}"
                )));
            }
            animations.reserve(num_anims);
            for _anim_idx in 0..num_anims {
                if mdla_end.saturating_sub(cur.pos) < 16 {
                    break;
                }
                let id = cur.read_u32()?;
                let _unk = cur.read_u32()?;
                let name = cur.read_cstr()?;
                let mode_str = cur.read_cstr()?;
                let mode = match mode_str.to_ascii_lowercase().as_str() {
                    "mirror" => MdlAnimMode::Mirror,
                    "single" => MdlAnimMode::Single,
                    _ => MdlAnimMode::Loop,
                };
                let fps = cur.read_f32()?;
                let frame_count = cur.read_u32()?;
                let _unk2 = cur.read_u32()?;
                let num_tracks = cur.read_u32()? as usize;
                let track_rem = mdla_end.saturating_sub(cur.pos);
                if num_tracks > track_rem / 8 {
                    return Err(MdlError::InvalidSection(format!(
                        "animation track count {num_tracks} exceeds remaining bytes {track_rem}"
                    )));
                }
                let mut tracks = Vec::with_capacity(num_tracks);
                for _ in 0..num_tracks {
                    let flags = cur.read_u32()?;
                    let track_bytes = cur.read_u32()? as usize;
                    if track_bytes > mdla_end.saturating_sub(cur.pos) {
                        return Err(MdlError::InvalidSection(format!(
                            "animation track byte length {track_bytes} exceeds MDLA section bounds"
                        )));
                    }
                    let raw = cur.read_bytes(track_bytes)?;
                    let kf_count = track_bytes / 36;
                    let mut frames = Vec::with_capacity(kf_count);
                    for k in 0..kf_count {
                        let base = k * 36;
                        frames.push(MdlKeyframe {
                            pos: [
                                read_f32_le(raw, base),
                                read_f32_le(raw, base + 4),
                                read_f32_le(raw, base + 8),
                            ],
                            angles: [
                                read_f32_le(raw, base + 12),
                                read_f32_le(raw, base + 16),
                                read_f32_le(raw, base + 20),
                            ],
                            scale: [
                                read_f32_le(raw, base + 24),
                                read_f32_le(raw, base + 28),
                                read_f32_le(raw, base + 32),
                            ],
                        });
                    }
                    tracks.push(MdlAnimTrack { flags, frames });
                }
                animations.push(MdlAnimation {
                    id,
                    name,
                    mode,
                    fps,
                    frame_count,
                    tracks,
                });

                // Consume version-specific animation footer / extra curve blocks within MDLA bounds.
                let footer_rem = mdla_end.saturating_sub(cur.pos);
                if mdla_version <= 1 {
                    if footer_rem >= 4 {
                        let _ = cur.read_bytes(4)?;
                    }
                } else if mdla_version <= 3 {
                    if footer_rem >= 9 {
                        let _ = cur.read_bytes(9)?;
                    }
                } else if footer_rem >= 6 {
                    let _event_count = cur.read_u32()?;
                    let _flag = cur.read_u8()?;
                    let extra_blocks = cur.read_u8()? as usize;
                    for _ in 0..extra_blocks {
                        if mdla_end.saturating_sub(cur.pos) < 12 {
                            return Err(MdlError::InvalidSection(
                                "truncated MDLA extra curve block header".into(),
                            ));
                        }
                        let _u0 = cur.read_u32()?;
                        let _f0 = cur.read_f32()?;
                        let sub_count = cur.read_u32()? as usize;
                        let sub_rem = mdla_end.saturating_sub(cur.pos);
                        if sub_count > sub_rem / 4 {
                            return Err(MdlError::InvalidSection(format!(
                                "MDLA extra curve sub-track count {sub_count} exceeds remaining bytes {sub_rem}"
                            )));
                        }
                        for _ in 0..sub_count {
                            let byte_len = cur.read_u32()? as usize;
                            if byte_len > mdla_end.saturating_sub(cur.pos) {
                                return Err(MdlError::InvalidSection(format!(
                                    "MDLA extra curve payload {byte_len} exceeds MDLA section bounds"
                                )));
                            }
                            let _ = cur.read_bytes(byte_len)?;
                        }
                    }
                    if mdla_end.saturating_sub(cur.pos) >= 29 {
                        let _ = cur.read_bytes(29)?;
                    }
                }
            }
        }

        Ok(Self {
            magic,
            material,
            vertex_format,
            vertices,
            indices,
            bones,
            attachments,
            animations,
            blend_shapes: Vec::new(),
        })
    }

    /// Computes area-weighted smooth vertex normals from triangle `indices` and `pos`.
    pub fn compute_smooth_normals(&mut self) {
        let mut accum = vec![[0.0f32; 3]; self.vertices.len()];
        for tri in self.indices.as_chunks::<3>().0 {
            let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            if i0 >= self.vertices.len() || i1 >= self.vertices.len() || i2 >= self.vertices.len() {
                continue;
            }
            let p0 = self.vertices[i0].pos;
            let p1 = self.vertices[i1].pos;
            let p2 = self.vertices[i2].pos;
            let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
            let n = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            for idx in [i0, i1, i2] {
                accum[idx][0] += n[0];
                accum[idx][1] += n[1];
                accum[idx][2] += n[2];
            }
        }
        for (v, acc) in self.vertices.iter_mut().zip(accum) {
            let len = (acc[0] * acc[0] + acc[1] * acc[1] + acc[2] * acc[2]).sqrt();
            if len > 1e-6 {
                v.normal = [acc[0] / len, acc[1] / len, acc[2] / len];
            }
        }
    }

    /// Evaluates skinned 3D vertex positions at `time_sec` using the provided active
    /// animation layers (matched by `anim.id`, with single-animation fallback to index 0).
    pub fn evaluate_skinned_positions(
        &self,
        layers: &[MdlAnimPlayback],
        time_sec: f32,
    ) -> Vec<[f32; 3]> {
        self.evaluate_skinned_positions_and_attachments(layers, time_sec)
            .0
    }

    /// Evaluates both skinned 3D vertex positions and animated `MDAT` attachment world
    /// transforms in the puppet's local coordinate space.
    pub fn evaluate_skinned_positions_and_attachments(
        &self,
        layers: &[MdlAnimPlayback],
        time_sec: f32,
    ) -> (Vec<[f32; 3]>, Vec<EvaluatedAttachment>) {
        let mut scratch = MdlEvalScratch::default();
        let mut positions = Vec::with_capacity(self.vertices.len());
        let mut raw_atts = Vec::with_capacity(self.attachments.len());
        self.evaluate_into_scratch(
            layers,
            time_sec,
            &mut scratch,
            &mut positions,
            &mut raw_atts,
        );
        let attachments = raw_atts
            .into_iter()
            .filter_map(|(idx, pos, angle_z)| {
                self.attachments.get(idx).map(|att| EvaluatedAttachment {
                    name: att.name.clone(),
                    pos,
                    angle_z,
                })
            })
            .collect();
        (positions, attachments)
    }

    /// Zero-allocation per-frame puppet evaluator writing into caller-owned scratch and output
    /// buffers. Each attachment entry is `(attachment_index, pos, angle_z)` so no `String`
    /// names are cloned in the hot loop.
    pub fn evaluate_into_scratch(
        &self,
        layers: &[MdlAnimPlayback],
        time_sec: f32,
        scratch: &mut MdlEvalScratch,
        out_positions: &mut Vec<[f32; 3]>,
        out_attachments: &mut Vec<(usize, [f32; 3], f32)>,
    ) {
        out_positions.clear();
        out_attachments.clear();

        if self.bones.is_empty() {
            out_positions.reserve(self.vertices.len());
            for v in &self.vertices {
                out_positions.push(v.pos);
            }
            return;
        }

        let num_bones = self.bones.len();
        scratch.active_anims.clear();
        if !self.animations.is_empty() {
            for layer in layers {
                if layer.blend <= 0.0001 {
                    continue;
                }
                if let Some(anim_idx) = self.animations.iter().position(|a| a.id == layer.anim_id) {
                    scratch
                        .active_anims
                        .push((anim_idx, layer.rate, layer.blend, layer.additive));
                } else if self.animations.len() == 1 {
                    scratch
                        .active_anims
                        .push((0, layer.rate, layer.blend, layer.additive));
                }
            }
            if scratch.active_anims.is_empty() && layers.is_empty() {
                scratch.active_anims.push((0, 1.0, 1.0, false));
            }
        }

        if scratch.active_anims.is_empty() {
            scratch.local_mats.clear();
            scratch.local_mats.reserve(num_bones);
            for b in &self.bones {
                scratch.local_mats.push(b.bind_local);
            }
            compute_world_matrices_into(
                &self.bones,
                &scratch.local_mats,
                &mut scratch.world_anim,
                &mut scratch.world_state,
            );
            evaluate_attachments_into(&self.attachments, &scratch.world_anim, out_attachments);
            out_positions.reserve(self.vertices.len());
            for v in &self.vertices {
                out_positions.push(v.pos);
            }
            return;
        }

        scratch.local_mats.clear();
        scratch.local_mats.reserve(num_bones);
        for (bone_idx, bone) in self.bones.iter().enumerate() {
            let bind_pos = bone.bind_pos;
            let bind_ang = bone.bind_ang;
            let bind_scl = bone.bind_scl;

            let mut pos_acc = [0.0f32; 3];
            let mut ang_acc = [0.0f32; 3];
            let mut scl_acc = [0.0f32; 3];
            let mut weight_sum = 0.0f32;
            let mut has_additive = false;

            for &(anim_idx, rate, blend, additive) in &scratch.active_anims {
                if additive {
                    continue;
                }
                let anim = &self.animations[anim_idx];
                let Some(track) = anim.tracks.get(bone_idx) else {
                    continue;
                };
                if track.frames.is_empty() {
                    continue;
                }
                let kf = sample_track(
                    track,
                    anim.mode,
                    anim.fps,
                    anim.frame_count,
                    time_sec * rate,
                );
                for c in 0..3 {
                    pos_acc[c] += kf.pos[c] * blend;
                    ang_acc[c] += kf.angles[c] * blend;
                    scl_acc[c] += kf.scale[c] * blend;
                }
                weight_sum += blend;
            }

            let (mut pos, mut ang, mut scl) = if weight_sum > 1e-5 {
                let inv_w = 1.0 / weight_sum;
                (
                    [pos_acc[0] * inv_w, pos_acc[1] * inv_w, pos_acc[2] * inv_w],
                    [ang_acc[0] * inv_w, ang_acc[1] * inv_w, ang_acc[2] * inv_w],
                    [scl_acc[0] * inv_w, scl_acc[1] * inv_w, scl_acc[2] * inv_w],
                )
            } else {
                (bind_pos, bind_ang, bind_scl)
            };

            for &(anim_idx, rate, blend, additive) in &scratch.active_anims {
                if !additive {
                    continue;
                }
                let anim = &self.animations[anim_idx];
                let Some(track) = anim.tracks.get(bone_idx) else {
                    continue;
                };
                if track.frames.is_empty() {
                    continue;
                }
                has_additive = true;
                let kf = sample_track(
                    track,
                    anim.mode,
                    anim.fps,
                    anim.frame_count,
                    time_sec * rate,
                );
                for c in 0..3 {
                    pos[c] += (kf.pos[c] - bind_pos[c]) * blend;
                    ang[c] += (kf.angles[c] - bind_ang[c]) * blend;
                    scl[c] *= 1.0 + (kf.scale[c] / bind_scl[c].max(1e-5) - 1.0) * blend;
                }
            }

            if weight_sum > 1e-5 || has_additive {
                scratch.local_mats.push(mat4_from_trs(pos, ang, scl));
            } else {
                scratch.local_mats.push(bone.bind_local);
            }
        }

        compute_world_matrices_into(
            &self.bones,
            &scratch.local_mats,
            &mut scratch.world_anim,
            &mut scratch.world_state,
        );
        evaluate_attachments_into(&self.attachments, &scratch.world_anim, out_attachments);

        scratch.skin_mats.clear();
        scratch.skin_mats.reserve(num_bones);
        for i in 0..num_bones {
            scratch.skin_mats.push(mat4_mul(
                &scratch.world_anim[i],
                &self.bones[i].inv_world_bind,
            ));
        }

        out_positions.reserve(self.vertices.len());
        for v in &self.vertices {
            let mut accum = [0.0f32; 3];
            let mut w_sum = 0.0f32;
            for k in 0..4 {
                let w = v.bone_weights[k];
                if w <= 0.0 {
                    continue;
                }
                let b_idx = v.bone_indices[k] as usize;
                if let Some(m) = scratch.skin_mats.get(b_idx) {
                    let tp = mat4_transform_point(m, v.pos);
                    accum[0] += tp[0] * w;
                    accum[1] += tp[1] * w;
                    accum[2] += tp[2] * w;
                    w_sum += w;
                }
            }
            if w_sum > 1e-6 {
                let inv = 1.0 / w_sum;
                out_positions.push([accum[0] * inv, accum[1] * inv, accum[2] * inv]);
            } else {
                out_positions.push(v.pos);
            }
        }
    }
}

fn evaluate_attachments_into(
    attachments: &[MdlAttachment],
    world_bones: &[[f32; 16]],
    out: &mut Vec<(usize, [f32; 3], f32)>,
) {
    out.clear();
    out.reserve(attachments.len());
    for (idx, att) in attachments.iter().enumerate() {
        let m = if let Some(bm) = world_bones.get(att.bone_idx) {
            mat4_mul(bm, &att.local_mat)
        } else {
            att.local_mat
        };
        let pos = [m[12], m[13], m[14]];
        let angle_z = m[1].atan2(m[0]);
        out.push((idx, pos, angle_z));
    }
}

fn sample_track(
    track: &MdlAnimTrack,
    mode: MdlAnimMode,
    fps: f32,
    frame_count: u32,
    time_sec: f32,
) -> MdlKeyframe {
    let n = track.frames.len();
    if n == 1 {
        return track.frames[0];
    }
    let eff_count = (frame_count as usize).max(1).min(n);
    if eff_count <= 1 {
        return track.frames[0];
    }
    let raw_frame = time_sec * fps.max(0.0);
    let (idx0, idx1, frac) = match mode {
        MdlAnimMode::Loop => {
            let period = eff_count as f32;
            let f = raw_frame.rem_euclid(period);
            let i0 = (f.floor() as usize) % eff_count;
            let i1 = (i0 + 1) % eff_count;
            (i0, i1, f - f.floor())
        }
        MdlAnimMode::Mirror => {
            let span = (eff_count - 1) as f32;
            let period = span * 2.0;
            let f = raw_frame.rem_euclid(period);
            let mirrored = if f <= span { f } else { period - f };
            let i0 = (mirrored.floor() as usize).min(eff_count - 1);
            let i1 = (i0 + 1).min(eff_count - 1);
            (i0, i1, mirrored - mirrored.floor())
        }
        MdlAnimMode::Single => {
            let f = raw_frame.clamp(0.0, (eff_count - 1) as f32);
            let i0 = (f.floor() as usize).min(eff_count - 1);
            let i1 = (i0 + 1).min(eff_count - 1);
            (i0, i1, f - f.floor())
        }
    };

    let a = track.frames[idx0];
    let b = track.frames[idx1];
    MdlKeyframe {
        pos: [
            lerp(a.pos[0], b.pos[0], frac),
            lerp(a.pos[1], b.pos[1], frac),
            lerp(a.pos[2], b.pos[2], frac),
        ],
        angles: [
            lerp_angle(a.angles[0], b.angles[0], frac),
            lerp_angle(a.angles[1], b.angles[1], frac),
            lerp_angle(a.angles[2], b.angles[2], frac),
        ],
        scale: [
            lerp(a.scale[0], b.scale[0], frac),
            lerp(a.scale[1], b.scale[1], frac),
            lerp(a.scale[2], b.scale[2], frac),
        ],
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let mut diff = (b - a) % std::f32::consts::TAU;
    if diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    } else if diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    a + diff * t
}

#[inline]
fn read_f32_le(buf: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

const MAT4_IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, // col 0
    0.0, 1.0, 0.0, 0.0, // col 1
    0.0, 0.0, 1.0, 0.0, // col 2
    0.0, 0.0, 0.0, 1.0, // col 3
];

fn compute_world_matrices_into(
    bones: &[MdlBone],
    locals: &[[f32; 16]],
    worlds: &mut Vec<[f32; 16]>,
    state: &mut Vec<u8>,
) {
    let n = bones.len();
    worlds.clear();
    worlds.resize(n, MAT4_IDENTITY);
    state.clear();
    state.resize(n, 0); // 0 = unvisited, 1 = visiting, 2 = done

    fn resolve(
        idx: usize,
        bones: &[MdlBone],
        locals: &[[f32; 16]],
        worlds: &mut [[f32; 16]],
        state: &mut [u8],
    ) {
        if state[idx] == 2 {
            return;
        }
        if state[idx] == 1 {
            // Cycle guard
            worlds[idx] = locals[idx];
            return;
        }
        state[idx] = 1;
        let p = bones[idx].parent_idx;
        if p >= 0 && (p as usize) < bones.len() && (p as usize) != idx {
            let pidx = p as usize;
            resolve(pidx, bones, locals, worlds, state);
            worlds[idx] = mat4_mul(&worlds[pidx], &locals[idx]);
        } else {
            worlds[idx] = locals[idx];
        }
        state[idx] = 2;
    }

    for i in 0..n {
        resolve(i, bones, locals, worlds, state);
    }
}

fn compute_inv_world_binds(bones: &mut [MdlBone]) {
    let locals: Vec<[f32; 16]> = bones.iter().map(|b| b.bind_local).collect();
    let mut worlds = Vec::with_capacity(bones.len());
    let mut state = Vec::with_capacity(bones.len());
    compute_world_matrices_into(bones, &locals, &mut worlds, &mut state);
    for (bone, world) in bones.iter_mut().zip(worlds.iter()) {
        bone.inv_world_bind = mat4_invert(world).unwrap_or(MAT4_IDENTITY);
        bone.bind_pos = [
            bone.bind_local[12],
            bone.bind_local[13],
            bone.bind_local[14],
        ];
        let bind_sx = (bone.bind_local[0] * bone.bind_local[0]
            + bone.bind_local[1] * bone.bind_local[1]
            + bone.bind_local[2] * bone.bind_local[2])
            .sqrt()
            .max(1e-5);
        let bind_sy = (bone.bind_local[4] * bone.bind_local[4]
            + bone.bind_local[5] * bone.bind_local[5]
            + bone.bind_local[6] * bone.bind_local[6])
            .sqrt()
            .max(1e-5);
        let bind_sz = (bone.bind_local[8] * bone.bind_local[8]
            + bone.bind_local[9] * bone.bind_local[9]
            + bone.bind_local[10] * bone.bind_local[10])
            .sqrt()
            .max(1e-5);
        bone.bind_ang = [
            0.0,
            0.0,
            (bone.bind_local[1] / bind_sx).atan2(bone.bind_local[0] / bind_sx),
        ];
        bone.bind_scl = [bind_sx, bind_sy, bind_sz];
    }
}

/// Column-major 4x4 matrix multiplication `a * b`.
fn mat4_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

/// Column-major 4x4 TRS matrix: `T(pos) * Rz(ang.z) * Ry(ang.y) * Rx(ang.x) * S(scale)`.
fn mat4_from_trs(pos: [f32; 3], ang: [f32; 3], scale: [f32; 3]) -> [f32; 16] {
    let (sx, cx) = ang[0].sin_cos();
    let (sy, cy) = ang[1].sin_cos();
    let (sz, cz) = ang[2].sin_cos();

    // R = Rz * Ry * Rx
    let r00 = cz * cy;
    let r01 = cz * sy * sx - sz * cx;
    let r02 = cz * sy * cx + sz * sx;

    let r10 = sz * cy;
    let r11 = sz * sy * sx + cz * cx;
    let r12 = sz * sy * cx - cz * sx;

    let r20 = -sy;
    let r21 = cy * sx;
    let r22 = cy * cx;

    [
        r00 * scale[0],
        r10 * scale[0],
        r20 * scale[0],
        0.0,
        r01 * scale[1],
        r11 * scale[1],
        r21 * scale[1],
        0.0,
        r02 * scale[2],
        r12 * scale[2],
        r22 * scale[2],
        0.0,
        pos[0],
        pos[1],
        pos[2],
        1.0,
    ]
}

fn mat4_transform_point(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

fn mat4_invert(m: &[f32; 16]) -> Option<[f32; 16]> {
    let mut inv = [0.0f32; 16];

    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14]
        + m[13] * m[6] * m[11]
        - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14]
        - m[12] * m[6] * m[11]
        + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13]
        + m[12] * m[5] * m[11]
        - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13]
        - m[12] * m[5] * m[10]
        + m[12] * m[6] * m[9];

    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14]
        - m[13] * m[2] * m[11]
        + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14]
        + m[12] * m[2] * m[11]
        - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13]
        - m[12] * m[1] * m[11]
        + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13]
        + m[12] * m[1] * m[10]
        - m[12] * m[2] * m[9];

    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14]
        + m[13] * m[2] * m[7]
        - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14]
        - m[12] * m[2] * m[7]
        + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13]
        + m[12] * m[1] * m[7]
        - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13]
        - m[12] * m[1] * m[6]
        + m[12] * m[2] * m[5];

    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10]
        - m[9] * m[2] * m[7]
        + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10]
        + m[8] * m[2] * m[7]
        - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9]
        - m[8] * m[1] * m[7]
        + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9]
        + m[8] * m[1] * m[6]
        - m[8] * m[2] * m[5];

    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if det.abs() < 1e-10 {
        return None;
    }
    let inv_det = 1.0 / det;
    for v in &mut inv {
        *v *= inv_det;
    }
    Some(inv)
}

fn decode_skinned_vertices(
    vb_bytes: &[u8],
    stride: usize,
    bi_off: usize,
    bw_off: usize,
    uv_off: usize,
) -> Vec<MdlVertex> {
    let count = vb_bytes.len() / stride;
    let mut verts = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * stride;
        verts.push(MdlVertex {
            pos: [
                read_f32_le(vb_bytes, base),
                read_f32_le(vb_bytes, base + 4),
                read_f32_le(vb_bytes, base + 8),
            ],
            bone_indices: [
                read_u32_le(vb_bytes, base + bi_off),
                read_u32_le(vb_bytes, base + bi_off + 4),
                read_u32_le(vb_bytes, base + bi_off + 8),
                read_u32_le(vb_bytes, base + bi_off + 12),
            ],
            bone_weights: [
                read_f32_le(vb_bytes, base + bw_off),
                read_f32_le(vb_bytes, base + bw_off + 4),
                read_f32_le(vb_bytes, base + bw_off + 8),
                read_f32_le(vb_bytes, base + bw_off + 12),
            ],
            uv: [
                read_f32_le(vb_bytes, base + uv_off),
                read_f32_le(vb_bytes, base + uv_off + 4),
            ],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
        });
    }
    verts
}

fn decode_static_vertices(vb_bytes: &[u8], stride: usize, uv_off: usize) -> Vec<MdlVertex> {
    let count = vb_bytes.len() / stride;
    let mut verts = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * stride;
        verts.push(MdlVertex {
            pos: [
                read_f32_le(vb_bytes, base),
                read_f32_le(vb_bytes, base + 4),
                read_f32_le(vb_bytes, base + 8),
            ],
            bone_indices: [0; 4],
            bone_weights: [0.0; 4],
            uv: [
                read_f32_le(vb_bytes, base + uv_off),
                read_f32_le(vb_bytes, base + uv_off + 4),
            ],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
        });
    }
    verts
}

fn decode_vertices(vertex_format: u32, vb_bytes: &[u8]) -> Result<Vec<MdlVertex>, MdlError> {
    let len = vb_bytes.len();
    match vertex_format {
        0x0180_000f if len.is_multiple_of(80) => {
            Ok(decode_skinned_vertices(vb_bytes, 80, 40, 56, 72))
        }
        // MDLV0023 skinned mesh with 4-float position (pos.xyz + blend-shape/morph index in .w)
        0x0181_000e if len.is_multiple_of(84) => {
            Ok(decode_skinned_vertices(vb_bytes, 84, 44, 60, 76))
        }
        0x0181_0008 if len.is_multiple_of(56) => {
            Ok(decode_skinned_vertices(vb_bytes, 56, 16, 32, 48))
        }
        0x0180_0009 if len.is_multiple_of(52) => {
            Ok(decode_skinned_vertices(vb_bytes, 52, 12, 28, 44))
        }
        0x0001_000e if len.is_multiple_of(52) => Ok(decode_static_vertices(vb_bytes, 52, 44)),
        0x0000_000f if len.is_multiple_of(48) => Ok(decode_static_vertices(vb_bytes, 48, 40)),
        0x0001_0008 if len.is_multiple_of(24) => Ok(decode_static_vertices(vb_bytes, 24, 16)),
        0x0000_0009 if len.is_multiple_of(20) => Ok(decode_static_vertices(vb_bytes, 20, 12)),
        0x0180_000f | 0x0181_000e | 0x0181_0008 | 0x0180_0009 | 0x0001_000e | 0x0000_000f
        | 0x0001_0008 | 0x0000_0009 => Err(MdlError::UnsupportedVertexFormat(vertex_format, len)),
        fmt => {
            // Derive layout from attribute flags when a known bitmask combination is present.
            let pos_bytes = if (fmt & 0x0001_0000) != 0 {
                16
            } else if (fmt & 0x0000_0001) != 0 {
                12
            } else {
                0
            };
            if pos_bytes > 0 {
                let mut off = pos_bytes;
                if (fmt & 0x0000_0002) != 0 {
                    off += 12; // normal
                }
                if (fmt & 0x0000_0004) != 0 {
                    off += 16; // tangent
                }
                let has_skin = (fmt & 0x0180_0000) == 0x0180_0000;
                let (bi_off, bw_off) = if has_skin {
                    let bi = off;
                    off += 16;
                    let bw = off;
                    off += 16;
                    (bi, bw)
                } else {
                    (0, 0)
                };
                let uv_off = off;
                if (fmt & 0x0000_0008) != 0 {
                    off += 8; // texcoord
                }
                if off > pos_bytes && len.is_multiple_of(off) {
                    return if has_skin {
                        Ok(decode_skinned_vertices(
                            vb_bytes, off, bi_off, bw_off, uv_off,
                        ))
                    } else {
                        Ok(decode_static_vertices(vb_bytes, off, uv_off))
                    };
                }
            }

            let is_skinned = (fmt & 0x0180_0000) != 0;
            if is_skinned && len.is_multiple_of(84) {
                Ok(decode_skinned_vertices(vb_bytes, 84, 44, 60, 76))
            } else if is_skinned && len.is_multiple_of(80) {
                Ok(decode_skinned_vertices(vb_bytes, 80, 40, 56, 72))
            } else if is_skinned && len.is_multiple_of(52) {
                Ok(decode_skinned_vertices(vb_bytes, 52, 12, 28, 44))
            } else if !is_skinned && len.is_multiple_of(48) {
                Ok(decode_static_vertices(vb_bytes, 48, 40))
            } else if !is_skinned && len.is_multiple_of(20) {
                Ok(decode_static_vertices(vb_bytes, 20, 12))
            } else {
                Err(MdlError::UnsupportedVertexFormat(vertex_format, len))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_two_bone_mdl(mode: &str) -> Vec<u8> {
        let mut buf = Vec::new();
        // MDLV header
        buf.extend_from_slice(b"MDLV0021\0");
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(b"materials/puppet.json\0");
        for _ in 0..7 {
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
        buf.extend_from_slice(&0x0180_000fu32.to_le_bytes());

        // 3 vertices (80 bytes each): v0 bound to bone 0, v1 & v2 bound to bone 1
        let verts = [
            (
                [0.0f32, 0.0, 0.0],
                [0u32, 0, 0, 0],
                [1.0f32, 0.0, 0.0, 0.0],
                [0.0f32, 0.0],
            ),
            (
                [10.0, 0.0, 0.0],
                [1, 0, 0, 0],
                [1.0, 0.0, 0.0, 0.0],
                [1.0, 0.0],
            ),
            (
                [20.0, 0.0, 0.0],
                [1, 0, 0, 0],
                [1.0, 0.0, 0.0, 0.0],
                [1.0, 1.0],
            ),
        ];
        buf.extend_from_slice(&((verts.len() * 80) as u32).to_le_bytes());
        for (pos, bi, bw, uv) in verts {
            let mut v = [0u8; 80];
            for c in 0..3 {
                v[c * 4..c * 4 + 4].copy_from_slice(&pos[c].to_le_bytes());
            }
            for c in 0..4 {
                v[40 + c * 4..44 + c * 4].copy_from_slice(&bi[c].to_le_bytes());
                v[56 + c * 4..60 + c * 4].copy_from_slice(&bw[c].to_le_bytes());
            }
            v[72..76].copy_from_slice(&uv[0].to_le_bytes());
            v[76..80].copy_from_slice(&uv[1].to_le_bytes());
            buf.extend_from_slice(&v);
        }

        // Index buffer: 1 triangle
        buf.extend_from_slice(&6u32.to_le_bytes());
        for idx in [0u16, 1, 2] {
            buf.extend_from_slice(&idx.to_le_bytes());
        }

        // MDLS skeleton: 2 bones (root at origin, child at x=10)
        buf.extend_from_slice(b"MDLS0003\0");
        buf.extend_from_slice(&0u32.to_le_bytes()); // end_off
        buf.extend_from_slice(&2u32.to_le_bytes()); // num_bones

        // Bone 0 (root)
        buf.extend_from_slice(b"root\0");
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(-1i32).to_le_bytes());
        buf.extend_from_slice(&64u32.to_le_bytes());
        for v in MAT4_IDENTITY {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(b"\0");

        // Bone 1 (child translated +10 in X)
        buf.extend_from_slice(b"arm\0");
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&64u32.to_le_bytes());
        let child_bind = mat4_from_trs([10.0, 0.0, 0.0], [0.0; 3], [1.0; 3]);
        for v in child_bind {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(b"\0");

        // MDLA animation: 2 frames at 1 fps; frame 0 = bind, frame 1 = child rotated +90 deg Z
        buf.extend_from_slice(b"MDLA0006\0");
        buf.extend_from_slice(&0u32.to_le_bytes()); // end_off
        buf.extend_from_slice(&1u32.to_le_bytes()); // num_anims
        buf.extend_from_slice(&42u32.to_le_bytes()); // anim_id
        buf.extend_from_slice(&0u32.to_le_bytes()); // unk
        buf.extend_from_slice(b"wave\0");
        buf.extend_from_slice(mode.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&1.0f32.to_le_bytes()); // fps
        buf.extend_from_slice(&2u32.to_le_bytes()); // frame_count
        buf.extend_from_slice(&0u32.to_le_bytes()); // unk2
        buf.extend_from_slice(&2u32.to_le_bytes()); // num_tracks

        // Track 0 (root stays identity)
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(2u32 * 36).to_le_bytes());
        for _ in 0..2 {
            for v in [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }

        // Track 1 (child at x=10 rotates 0 -> PI/2 around Z)
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(2u32 * 36).to_le_bytes());
        for ang_z in [0.0f32, std::f32::consts::FRAC_PI_2] {
            for v in [10.0f32, 0.0, 0.0, 0.0, 0.0, ang_z, 1.0, 1.0, 1.0] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        buf.extend_from_slice(&[0u8; 35]);
        buf
    }

    #[test]
    fn parses_and_skins_two_bone_puppet() {
        let bytes = build_synthetic_two_bone_mdl("single");
        let mdl = MdlMesh::from_bytes(&bytes).expect("parse synthetic mdl");
        assert_eq!(mdl.material, "materials/puppet.json");
        assert_eq!(mdl.vertices.len(), 3);
        assert_eq!(mdl.indices, vec![0, 1, 2]);
        assert_eq!(mdl.bones.len(), 2);
        assert_eq!(mdl.animations.len(), 1);
        assert_eq!(mdl.animations[0].id, 42);
        assert_eq!(mdl.animations[0].mode, MdlAnimMode::Single);

        let playback = [MdlAnimPlayback {
            anim_id: 42,
            rate: 1.0,
            blend: 1.0,
            additive: false,
        }];

        // Frame 0: bind pose unchanged
        let p0 = mdl.evaluate_skinned_positions(&playback, 0.0);
        assert!((p0[2][0] - 20.0).abs() < 1e-4);
        assert!(p0[2][1].abs() < 1e-4);

        // Frame 1: v2 (originally at [20, 0, 0], local [10, 0, 0] from bone 1 at [10, 0, 0])
        // rotates +90 deg around Z -> [10, 10, 0]
        let p1 = mdl.evaluate_skinned_positions(&playback, 1.0);
        assert!((p1[1][0] - 10.0).abs() < 1e-4);
        assert!(p1[1][1].abs() < 1e-4);
        assert!((p1[2][0] - 10.0).abs() < 1e-3);
        assert!((p1[2][1] - 10.0).abs() < 1e-3);
    }

    #[test]
    fn mirror_mode_ping_pongs_back_to_bind_pose() {
        let bytes = build_synthetic_two_bone_mdl("mirror");
        let mdl = MdlMesh::from_bytes(&bytes).expect("parse mirror mdl");
        let playback = [MdlAnimPlayback {
            anim_id: 42,
            rate: 1.0,
            blend: 1.0,
            additive: false,
        }];
        let p2 = mdl.evaluate_skinned_positions(&playback, 2.0);
        assert!((p2[2][0] - 20.0).abs() < 1e-3);
        assert!(p2[2][1].abs() < 1e-3);
    }

    #[test]
    fn rejects_unbounded_counts_without_oom() {
        let base = build_synthetic_two_bone_mdl("single");

        // Bogus huge index_byte_len
        let mut bad_idx = base.clone();
        // Header + "materials/puppet.json\0" + 7*4 + fmt(4) + vb_len(4) + 3*80
        let ib_len_off = 9 + 12 + 22 + 28 + 4 + 4 + 240;
        bad_idx[ib_len_off..ib_len_off + 4].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
        assert!(MdlMesh::from_bytes(&bad_idx).is_err());

        // Bogus huge num_bones in MDLS
        let mut bad_bones = base.clone();
        let mdls_pos = bad_bones.windows(6).position(|w| w == b"MDLS00").unwrap();
        let num_bones_off = mdls_pos + 9 + 4;
        bad_bones[num_bones_off..num_bones_off + 4].copy_from_slice(&0x1000_0000u32.to_le_bytes());
        assert!(MdlMesh::from_bytes(&bad_bones).is_err());

        // Bogus huge num_anims in MDLA
        let mut bad_anims = base.clone();
        let mdla_pos = bad_anims.windows(6).position(|w| w == b"MDLA00").unwrap();
        let num_anims_off = mdla_pos + 9 + 4;
        bad_anims[num_anims_off..num_anims_off + 4].copy_from_slice(&0x1000_0000u32.to_le_bytes());
        assert!(MdlMesh::from_bytes(&bad_anims).is_err());

        // Bogus huge num_tracks in MDLA
        let mut bad_tracks = base;
        let mdla_pos = bad_tracks.windows(6).position(|w| w == b"MDLA00").unwrap();
        // 9 (magic) + 4 (end_off) + 4 (num_anims) + 8 (id+unk) + 5 ("wave\0") + 7 ("single\0") + 12 (fps+frame_count+unk2)
        let num_tracks_off = mdla_pos + 9 + 4 + 4 + 8 + 5 + 7 + 12;
        bad_tracks[num_tracks_off..num_tracks_off + 4]
            .copy_from_slice(&0x1000_0000u32.to_le_bytes());
        assert!(MdlMesh::from_bytes(&bad_tracks).is_err());
    }

    #[test]
    fn parses_legacy_mdlv13_mdlv16_and_static_mdlv23() {
        // MDLV0013 with 52-byte skinned vertex format (0x0180_0009)
        let mut v13 = Vec::new();
        v13.extend_from_slice(b"MDLV0013\0");
        v13.extend_from_slice(&0x0180_0009u32.to_le_bytes()); // h0 = vertex_format
        v13.extend_from_slice(&1u32.to_le_bytes());
        v13.extend_from_slice(&1u32.to_le_bytes());
        v13.extend_from_slice(b"materials/v13.json\0");
        v13.extend_from_slice(&0u32.to_le_bytes()); // 1 u32 submesh_flags
        v13.extend_from_slice(&52u32.to_le_bytes()); // 1 vertex
        let mut vert52 = [0u8; 52];
        vert52[0..4].copy_from_slice(&3.5f32.to_le_bytes());
        vert52[28..32].copy_from_slice(&1.0f32.to_le_bytes());
        vert52[44..48].copy_from_slice(&0.5f32.to_le_bytes());
        v13.extend_from_slice(&vert52);
        v13.extend_from_slice(&0u32.to_le_bytes()); // 0 indices
        let m13 = MdlMesh::from_bytes(&v13).expect("parse MDLV0013");
        assert_eq!(m13.vertex_format, 0x0180_0009);
        assert_eq!(m13.vertices.len(), 1);
        assert!((m13.vertices[0].pos[0] - 3.5).abs() < 1e-6);
        assert!((m13.vertices[0].uv[0] - 0.5).abs() < 1e-6);

        // MDLV0016 with 52-byte skinned vertex format (0x0180_0009)
        let mut v16 = Vec::new();
        v16.extend_from_slice(b"MDLV0016\0");
        v16.extend_from_slice(&0x0180_0009u32.to_le_bytes());
        v16.extend_from_slice(&1u32.to_le_bytes());
        v16.extend_from_slice(&1u32.to_le_bytes());
        v16.extend_from_slice(b"materials/v16.json\0");
        v16.extend_from_slice(&0u32.to_le_bytes()); // 1 u32 submesh_flags
        v16.extend_from_slice(&0x0180_0009u32.to_le_bytes()); // explicit vertex_format
        v16.extend_from_slice(&52u32.to_le_bytes());
        v16.extend_from_slice(&vert52);
        v16.extend_from_slice(&0u32.to_le_bytes());
        let m16 = MdlMesh::from_bytes(&v16).expect("parse MDLV0016");
        assert_eq!(m16.vertex_format, 0x0180_0009);
        assert_eq!(m16.vertices.len(), 1);

        // MDLV0023 with 48-byte static mesh vertex format (0x0000_000f)
        let mut v23 = Vec::new();
        v23.extend_from_slice(b"MDLV0023\0");
        v23.extend_from_slice(&0x0000_000fu32.to_le_bytes());
        v23.extend_from_slice(&1u32.to_le_bytes());
        v23.extend_from_slice(&1u32.to_le_bytes());
        v23.extend_from_slice(b"materials/static.json\0");
        for _ in 0..7 {
            v23.extend_from_slice(&0u32.to_le_bytes());
        }
        v23.extend_from_slice(&0x0000_000fu32.to_le_bytes());
        v23.extend_from_slice(&48u32.to_le_bytes());
        let mut vert48 = [0u8; 48];
        vert48[0..4].copy_from_slice(&7.25f32.to_le_bytes());
        vert48[40..44].copy_from_slice(&0.75f32.to_le_bytes());
        v23.extend_from_slice(&vert48);
        v23.extend_from_slice(&0u32.to_le_bytes());
        let m23 = MdlMesh::from_bytes(&v23).expect("parse static MDLV0023");
        assert_eq!(m23.vertex_format, 0x0000_000f);
        assert_eq!(m23.vertices.len(), 1);
        assert!((m23.vertices[0].pos[0] - 7.25).abs() < 1e-6);
        assert!((m23.vertices[0].uv[0] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn parses_and_evaluates_mdat_bone_attachments() {
        let mut raw = build_synthetic_two_bone_mdl("loop");
        let mdla_idx = raw
            .windows(6)
            .position(|w| w == b"MDLA00")
            .expect("MDLA section");
        let mut mdat = Vec::new();
        mdat.extend_from_slice(b"MDAT0001\0");
        let end_off = (mdla_idx + 9 + 4 + 2 + 2 + 5 + 64) as u32;
        mdat.extend_from_slice(&end_off.to_le_bytes());
        mdat.extend_from_slice(&1u16.to_le_bytes()); // 1 attachment
        mdat.extend_from_slice(&1u16.to_le_bytes()); // attached to child bone 1
        mdat.extend_from_slice(b"head\0");
        let att_mat = mat4_from_trs([-5.0, 12.0, 0.0], [0.0; 3], [1.0; 3]);
        for f in att_mat {
            mdat.extend_from_slice(&f.to_le_bytes());
        }
        raw.splice(mdla_idx..mdla_idx, mdat);

        let mdl = MdlMesh::from_bytes(&raw).expect("parse MDL with MDAT");
        assert_eq!(mdl.attachments.len(), 1);
        assert_eq!(mdl.attachments[0].name, "head");
        assert_eq!(mdl.attachments[0].bone_idx, 1);

        // Bind pose: bone 0 at (0,0), bone 1 at (10,0), attachment offset (-5, 12) => (5, 12)
        let (_, atts0) = mdl.evaluate_skinned_positions_and_attachments(&[], 0.0);
        assert_eq!(atts0.len(), 1);
        assert!((atts0[0].pos[0] - 5.0).abs() < 1e-3);
        assert!((atts0[0].pos[1] - 12.0).abs() < 1e-3);
    }

    #[test]
    fn computes_smooth_normals_for_3d_triangle_mesh() {
        let mut mesh = MdlMesh {
            magic: "MDLV0023".to_string(),
            material: String::new(),
            vertex_format: 0x0f,
            vertices: vec![
                MdlVertex {
                    pos: [0.0, 0.0, 0.0],
                    bone_indices: [0; 4],
                    bone_weights: [0.0; 4],
                    uv: [0.0, 0.0],
                    normal: [0.0, 0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                },
                MdlVertex {
                    pos: [1.0, 0.0, 0.0],
                    bone_indices: [0; 4],
                    bone_weights: [0.0; 4],
                    uv: [1.0, 0.0],
                    normal: [0.0, 0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                },
                MdlVertex {
                    pos: [0.0, 1.0, 0.0],
                    bone_indices: [0; 4],
                    bone_weights: [0.0; 4],
                    uv: [0.0, 1.0],
                    normal: [0.0, 0.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                },
            ],
            indices: vec![0, 1, 2],
            bones: Vec::new(),
            attachments: Vec::new(),
            animations: Vec::new(),
            blend_shapes: Vec::new(),
        };
        mesh.compute_smooth_normals();
        for v in &mesh.vertices {
            assert!((v.normal[2] - 1.0).abs() < 1e-5);
        }
    }

    fn append_single_track_anim(buf: &mut Vec<u8>, id: u32, name: &str, mode: &str, frames: u32) {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // unk
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        buf.extend_from_slice(mode.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&30.0f32.to_le_bytes()); // fps
        buf.extend_from_slice(&frames.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // unk2
        buf.extend_from_slice(&1u32.to_le_bytes()); // num_tracks
        buf.extend_from_slice(&0u32.to_le_bytes()); // flags
        buf.extend_from_slice(&36u32.to_le_bytes()); // 1 keyframe
        for v in [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    #[test]
    fn parses_multi_anim_mdla0006_with_extra_curve_block() {
        let mut raw = build_synthetic_two_bone_mdl("loop");
        let mdla_pos = raw.windows(6).position(|w| w == b"MDLA00").unwrap();
        raw.truncate(mdla_pos);

        raw.extend_from_slice(b"MDLA0006\0");
        let end_off_pos = raw.len();
        raw.extend_from_slice(&0u32.to_le_bytes()); // patched below
        raw.extend_from_slice(&2u32.to_le_bytes()); // num_anims = 2

        // Anim 0 with an extra curve block (matches Workshop 3429616795)
        append_single_track_anim(&mut raw, 264, "Animation 1", "loop", 252);
        raw.extend_from_slice(&0u32.to_le_bytes()); // event_count
        raw.push(0); // flag
        raw.push(1); // extra_blocks = 1
        raw.extend_from_slice(&1u32.to_le_bytes()); // u0
        raw.extend_from_slice(&6.797f32.to_le_bytes()); // f0
        raw.extend_from_slice(&1u32.to_le_bytes()); // sub_count = 1
        raw.extend_from_slice(&16u32.to_le_bytes()); // byte_len = 16 (4 floats)
        for v in [0.0f32, 0.25, 0.75, 1.0] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        raw.extend_from_slice(&[0u8; 29]); // tail

        // Anim 1 with no extra curve block
        append_single_track_anim(&mut raw, 280, "Animation 2", "loop", 120);
        raw.extend_from_slice(&[0u8; 35]);

        let end_off = raw.len() as u32;
        raw[end_off_pos..end_off_pos + 4].copy_from_slice(&end_off.to_le_bytes());

        let mdl = MdlMesh::from_bytes(&raw).expect("parse multi-anim MDLA0006 with extra curve");
        assert_eq!(mdl.animations.len(), 2);
        assert_eq!(mdl.animations[0].id, 264);
        assert_eq!(mdl.animations[0].name, "Animation 1");
        assert_eq!(mdl.animations[0].frame_count, 252);
        assert_eq!(mdl.animations[1].id, 280);
        assert_eq!(mdl.animations[1].name, "Animation 2");
        assert_eq!(mdl.animations[1].frame_count, 120);
    }

    #[test]
    fn parses_multi_anim_mdla0003_with_9_byte_footer() {
        let mut raw = build_synthetic_two_bone_mdl("loop");
        let mdla_pos = raw.windows(6).position(|w| w == b"MDLA00").unwrap();
        raw.truncate(mdla_pos);

        raw.extend_from_slice(b"MDLA0003\0");
        let end_off_pos = raw.len();
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&2u32.to_le_bytes());

        append_single_track_anim(&mut raw, 10, "Idle", "loop", 60);
        raw.extend_from_slice(&[0u8; 9]);

        append_single_track_anim(&mut raw, 11, "Blink", "single", 30);
        raw.extend_from_slice(&[0u8; 9]);

        let end_off = raw.len() as u32;
        raw[end_off_pos..end_off_pos + 4].copy_from_slice(&end_off.to_le_bytes());

        let mdl = MdlMesh::from_bytes(&raw).expect("parse multi-anim MDLA0003");
        assert_eq!(mdl.animations.len(), 2);
        assert_eq!(mdl.animations[0].id, 10);
        assert_eq!(mdl.animations[1].id, 11);
        assert_eq!(mdl.animations[1].mode, MdlAnimMode::Single);
    }

    #[test]
    fn parses_skinned_mdlv23_with_vec4_pos_format_0x0181000e() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"MDLV0023\0");
        raw.extend_from_slice(&0x0180_0009u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(b"materials/puppet84.json\0");
        for _ in 0..7 {
            raw.extend_from_slice(&0u32.to_le_bytes());
        }
        raw.extend_from_slice(&0x0181_000eu32.to_le_bytes());
        // 4 vertices * 84 = 336 bytes (note: 336 is ALSO a multiple of 48!)
        raw.extend_from_slice(&(4u32 * 84).to_le_bytes());
        for i in 0..4u32 {
            let mut v = [0u8; 84];
            let x = 10.0 * (i as f32 + 1.0);
            let y = 20.0 * (i as f32 + 1.0);
            v[0..4].copy_from_slice(&x.to_le_bytes());
            v[4..8].copy_from_slice(&y.to_le_bytes());
            v[12..16].copy_from_slice(&(i as f32).to_le_bytes()); // morph/blend-shape idx
            v[44..48].copy_from_slice(&(49 + i).to_le_bytes()); // bone_indices[0]
            v[60..64].copy_from_slice(&0.75f32.to_le_bytes()); // bone_weights[0]
            v[64..68].copy_from_slice(&0.25f32.to_le_bytes()); // bone_weights[1]
            v[76..80].copy_from_slice(&0.625f32.to_le_bytes()); // u
            v[80..84].copy_from_slice(&0.125f32.to_le_bytes()); // v
            raw.extend_from_slice(&v);
        }
        raw.extend_from_slice(&6u32.to_le_bytes());
        for idx in [0u16, 1, 2] {
            raw.extend_from_slice(&idx.to_le_bytes());
        }

        let mdl = MdlMesh::from_bytes(&raw).expect("parse 84-byte 0x0181000e MDL");
        assert_eq!(mdl.vertex_format, 0x0181_000e);
        assert_eq!(mdl.vertices.len(), 4);
        assert!((mdl.vertices[0].pos[0] - 10.0).abs() < 1e-5);
        assert!((mdl.vertices[3].pos[1] - 80.0).abs() < 1e-5);
        assert_eq!(mdl.vertices[0].bone_indices[0], 49);
        assert_eq!(mdl.vertices[3].bone_indices[0], 52);
        assert!((mdl.vertices[0].bone_weights[0] - 0.75).abs() < 1e-5);
        assert!((mdl.vertices[0].uv[0] - 0.625).abs() < 1e-5);
        assert!((mdl.vertices[0].uv[1] - 0.125).abs() < 1e-5);
    }
}
