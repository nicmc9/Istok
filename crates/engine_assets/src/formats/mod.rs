//! Встроенные форматы.

mod animation;
mod gltf;
mod image;
mod ktx2;
mod shader;
mod skeleton;

pub use self::animation::{AnimationClip, Channel, Interpolation, Keyframes, Sample};
pub use self::gltf::{AlphaMode, Gltf, GltfLoader, Material, Mesh, Node, Primitive, Skin};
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
