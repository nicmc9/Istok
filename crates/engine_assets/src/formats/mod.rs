//! Встроенные форматы.

mod animation;
mod compress;
mod data;
mod gltf;
mod image;
mod ktx2;
mod shader;
mod skeleton;

pub use self::animation::{
    Animatable, AnimationClip, BoneCurve, BoneSample, BoneTrack, ClipEvent, Curve, Interpolation,
    Keys, MorphTrack, PropertyTrack, SpriteFrame, SpriteTrack, Value,
};
pub use self::compress::{Channel, PackedCurve, compress, skeleton_height};
pub use self::data::{DataLoader, parse as parse_data};
pub use self::gltf::{
    AlphaMode, Gltf, GltfLoader, Material, Mesh, MorphTarget, Node, Primitive, Shading, Skin,
};
pub use self::image::{ColorSpace, Image, ImageLoader};
pub use self::shader::{Shader, ShaderLoader};
pub use self::skeleton::{BoneTransform, Skeleton};

use engine_core::App;

use crate::AssetAppExt;

pub(crate) fn register(app: &mut App) {
    app.register_loader(ImageLoader)
        .register_loader(ShaderLoader)
        .init_asset::<Mesh>()
        .init_asset::<Material>()
        .init_asset::<AnimationClip>()
        .init_asset::<Skeleton>()
        .register_loader(GltfLoader);
}
