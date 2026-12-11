pub mod mdl;
pub mod particle;
pub mod pkg;
pub mod properties;
pub mod scene;
pub mod tex;
pub mod vfs;

pub use mdl::{
    EvaluatedAttachment, MdlAnimMode, MdlAnimPlayback, MdlAnimTrack, MdlAnimation, MdlAttachment,
    MdlBlendShape, MdlBone, MdlError, MdlEvalScratch, MdlKeyframe, MdlMesh, MdlVertex,
};
pub use particle::{
    ParticleChild, ParticleControlPoint, ParticleDocument, ParticleEmitter, ParticleInitializer,
    ParticleOperator, ParticleRenderer,
};
pub use pkg::{PkgArchive, PkgEntry, PkgError};
pub use properties::{ProjectPropertyDef, ProjectPropertyKind, parse_project_properties};
pub use scene::{
    AnimationLayerDef, EffectDocument, EffectPassRef, LayerEffectOverride, MaterialDocument,
    MaterialPass, ModelDocument, ParticleInstanceOverride, SceneCamera, SceneCameraKeyframe,
    SceneCameraPath, SceneDocument, SceneGeneral, SceneKeyframe, SceneLight, SceneLightKind,
    SceneObject, SceneTimelineAnimation, SceneValue, TimelineMode, extract_shader_constant_script,
    parse_timeline_animation, parse_vec2, parse_vec3, parse_vec4, resolve_shader_constant_animated,
};
pub use tex::{
    TexError, TexFlags, TexFormat, TexHeaderMeta, TexImage, TexMipmap, TexPayload, TexSpriteFrame,
};
pub use vfs::SceneVfs;
