pub mod mdl;
pub mod particle;
pub mod pkg;
pub mod properties;
pub mod scene;
pub mod tex;
pub mod vfs;

pub use mdl::{
    MdlAnimMode, MdlAnimPlayback, MdlAnimTrack, MdlAnimation, MdlBone, MdlError, MdlKeyframe,
    MdlMesh, MdlVertex,
};
pub use particle::{
    ParticleChild, ParticleControlPoint, ParticleDocument, ParticleEmitter, ParticleInitializer,
    ParticleOperator, ParticleRenderer,
};
pub use pkg::{PkgArchive, PkgEntry, PkgError};
pub use properties::{ProjectPropertyDef, ProjectPropertyKind, parse_project_properties};
pub use scene::{
    AnimationLayerDef, EffectDocument, EffectPassRef, LayerEffectOverride, MaterialDocument,
    MaterialPass, ModelDocument, ParticleInstanceOverride, SceneDocument, SceneObject, SceneValue,
    extract_shader_constant_script, parse_vec2, parse_vec3, parse_vec4,
};
pub use tex::{TexError, TexFlags, TexFormat, TexImage, TexMipmap, TexPayload, TexSpriteFrame};
pub use vfs::SceneVfs;
