//! glTF 2.0 (`.gltf` с внешними файлами и `.glb`). Разбор — крейт `gltf`, но буферы и
//! внешние текстуры читаются через нашу VFS: тот же кеш, сеть и пути, что у всех ресурсов.
//!
//! Результат — данные на CPU. В GPU их переведёт рендер (этап 5).

use engine_ecs::prelude::{TypePath, bevy_reflect};
use std::collections::HashSet;

use engine_core::tasks::BoxedFuture;
use engine_math::{Aabb, Quat, Vec3};

use super::animation::{AnimationClip, BoneCurve, BoneTrack, Interpolation, Keys, MorphTrack};
use super::image::{ColorSpace, Image};
use super::skeleton::{BoneTransform, Skeleton};
use crate::{Asset, AssetError, AssetLoader, Bytes, Handle, LoadContext};

/// Часть меша с одним материалом.
#[derive(Debug, Clone)]
pub struct Primitive {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 4]>,
    pub uvs: Vec<[f32; 2]>,
    /// Индексы костей и веса для скиннинга (4 кости на вершину).
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    /// Индекс в `Gltf::materials`.
    pub material: Option<usize>,
    /// Границы в локальных координатах меша — для отсечения.
    pub bounds: Aabb,
    /// Формы морфов (blend shapes, АН-15): сдвиг каждой вершины для веса 1.
    pub morph_targets: Vec<MorphTarget>,
}

/// Форма морфа: сдвиги позиций и нормалей по вершинам (нормалей может не быть).
/// Вершина = поза + Σ вес · сдвиг.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MorphTarget {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

/// Меш. Вложенный ресурс: путь `файл.glb#Mesh0`.
#[derive(Debug, Clone, Default, TypePath)]
pub struct Mesh {
    pub name: String,
    pub primitives: Vec<Primitive>,
    /// Веса морфов по умолчанию — по одному на форму (у всех примитивов меша их поровну).
    pub morph_weights: Vec<f32>,
}

impl Mesh {
    /// Сколько форм морфов у меша.
    pub fn morph_count(&self) -> usize {
        self.primitives
            .iter()
            .map(|p| p.morph_targets.len())
            .max()
            .unwrap_or(0)
    }
}

impl Asset for Mesh {
    fn memory_category(&self) -> crate::MemoryCategory {
        crate::MemoryCategory::Mesh
    }
    fn memory_size(&self) -> u64 {
        self.primitives
            .iter()
            .map(|p| {
                size_of_slice(&p.positions)
                    + size_of_slice(&p.normals)
                    + size_of_slice(&p.tangents)
                    + size_of_slice(&p.uvs)
                    + size_of_slice(&p.joints)
                    + size_of_slice(&p.weights)
                    + size_of_slice(&p.indices)
                    + p.morph_targets
                        .iter()
                        .map(|t| size_of_slice(&t.positions) + size_of_slice(&t.normals))
                        .sum::<u64>()
            })
            .sum()
    }
}

fn size_of_slice<T>(items: &[T]) -> u64 {
    u64::try_from(std::mem::size_of_val(items)).unwrap_or(u64::MAX)
}

impl Mesh {
    pub fn vertex_count(&self) -> usize {
        self.primitives.iter().map(|p| p.positions.len()).sum()
    }
    pub fn triangle_count(&self) -> usize {
        self.primitives.iter().map(|p| p.indices.len() / 3).sum()
    }

    /// Квадратная плоскость `size × size` в XZ, нормаль вверх (+Y), центр в начале координат.
    /// UV повторяется раз в метр — текстура не растягивается на большой плоскости.
    pub fn plane(size: f32) -> Self {
        let h = size * 0.5;
        let positions = vec![[-h, 0.0, -h], [h, 0.0, -h], [h, 0.0, h], [-h, 0.0, h]];
        let uvs = vec![[0.0, 0.0], [size, 0.0], [size, size], [0.0, size]];
        let bounds = Aabb::from_points(positions.iter().map(|p| Vec3::from_array(*p)));
        Self {
            name: "plane".to_owned(),
            primitives: vec![Primitive {
                positions,
                normals: vec![[0.0, 1.0, 0.0]; 4],
                tangents: Vec::new(),
                uvs,
                joints: Vec::new(),
                weights: Vec::new(),
                // Против часовой стрелки, если смотреть сверху — лицевая сторона вверх
                indices: vec![0, 2, 1, 0, 3, 2],
                material: None,
                bounds,
                morph_targets: Vec::new(),
            }],
            morph_weights: Vec::new(),
        }
    }
}

impl Mesh {
    /// Параллелепипед с половинами размеров `half`, центр в начале координат. У каждой грани
    /// свои вершины — нормали резкие, UV на грани 0..1.
    pub fn cuboid(half: Vec3) -> Self {
        // (нормаль, ось U, ось V) грани; U × V = нормаль — обход против часовой стрелки
        let faces = [
            (Vec3::X, Vec3::NEG_Z, Vec3::Y),
            (Vec3::NEG_X, Vec3::Z, Vec3::Y),
            (Vec3::Y, Vec3::X, Vec3::NEG_Z),
            (Vec3::NEG_Y, Vec3::X, Vec3::Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
        ];
        let mut positions = Vec::with_capacity(24);
        let mut normals = Vec::with_capacity(24);
        let mut uvs = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        for (normal, u, v) in faces {
            let base = u32::try_from(positions.len()).unwrap_or(0);
            for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                positions.push(((normal + u * su + v * sv) * half).to_array());
                normals.push(normal.to_array());
                uvs.push([f32::midpoint(su, 1.0), f32::midpoint(1.0, -sv)]);
            }
            indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        Self::from_parts("cuboid", positions, normals, uvs, indices)
    }

    /// Сфера из `rings` колец по `segments` вершин (UV-сфера), центр в начале координат.
    pub fn sphere(radius: f32, segments: u32, rings: u32) -> Self {
        let (segments, rings) = (segments.max(3), rings.max(2));
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        #[allow(clippy::cast_precision_loss)] // сотни вершин
        for ring in 0..=rings {
            let v = ring as f32 / rings as f32;
            let theta = v * std::f32::consts::PI; // от северного полюса
            for segment in 0..=segments {
                let u = segment as f32 / segments as f32;
                let phi = u * std::f32::consts::TAU;
                let normal = Vec3::new(
                    theta.sin() * phi.cos(),
                    theta.cos(),
                    -theta.sin() * phi.sin(),
                );
                positions.push((normal * radius).to_array());
                normals.push(normal.to_array());
                uvs.push([u, v]);
            }
        }
        let row = segments + 1;
        let mut indices = Vec::new();
        for ring in 0..rings {
            for segment in 0..segments {
                let a = ring * row + segment;
                let b = a + row;
                indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        Self::from_parts("sphere", positions, normals, uvs, indices)
    }

    /// Капсула вдоль Y: цилиндр высотой `height` (без полусфер) и полусферы радиуса
    /// `radius`; низ на `-height/2 - radius`, центр в начале координат. Юнит, пешка, столб.
    pub fn capsule(radius: f32, height: f32, segments: u32, rings: u32) -> Self {
        // Чётное число колец: экватор — граница полусфер, его ряд вершин раздваивается
        let (segments, rings) = (segments.max(3), (rings.max(2) + 1) & !1);
        let half = height.max(0.0) * 0.5;
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let total = radius * std::f32::consts::PI + height.max(0.0);
        #[allow(clippy::cast_precision_loss)] // сотни вершин
        for ring in 0..=rings + 1 {
            // Кольцо `rings / 2` повторено: верхняя копия — у верхней полусферы, нижняя — у нижней
            let (sphere_ring, top) = if ring <= rings / 2 {
                (ring, true)
            } else {
                (ring - 1, false)
            };
            let theta = sphere_ring as f32 / rings as f32 * std::f32::consts::PI;
            let lift = if top { half } else { -half };
            // V по длине поверхности: текстура не растягивается на цилиндре
            let arc = theta * radius + if top { 0.0 } else { height.max(0.0) };
            for segment in 0..=segments {
                let u = segment as f32 / segments as f32;
                let phi = u * std::f32::consts::TAU;
                let normal = Vec3::new(
                    theta.sin() * phi.cos(),
                    theta.cos(),
                    -theta.sin() * phi.sin(),
                );
                positions.push((normal * radius + Vec3::Y * lift).to_array());
                normals.push(normal.to_array());
                uvs.push([u, arc / total.max(1e-6)]);
            }
        }
        let row = segments + 1;
        let mut indices = Vec::new();
        for ring in 0..=rings {
            for segment in 0..segments {
                let a = ring * row + segment;
                let b = a + row;
                indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        Self::from_parts("capsule", positions, normals, uvs, indices)
    }

    fn from_parts(
        name: &str,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        indices: Vec<u32>,
    ) -> Self {
        let bounds = Aabb::from_points(positions.iter().map(|p| Vec3::from_array(*p)));
        Self {
            name: name.to_owned(),
            primitives: vec![Primitive {
                positions,
                normals,
                tangents: Vec::new(),
                uvs,
                joints: Vec::new(),
                weights: Vec::new(),
                indices,
                material: None,
                bounds,
                morph_targets: Vec::new(),
            }],
            morph_weights: Vec::new(),
        }
    }
}

/// Как освещена поверхность (ИГ-02). Обычно стиль задаёт камера (`SurfaceStyle` рендера),
/// материал может быть исключением: честный металл в мультяшной сцене.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shading {
    /// Кук–Торранс, как в glTF.
    Pbr,
    /// Полосы по рампе, блик пятном, ободок.
    Toon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask(u8),
    Blend,
}

/// PBR-материал (metallic-roughness, как в glTF). Вложенный ресурс: `файл.glb#Material0`.
#[derive(Debug, Clone, TypePath)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 4],
    pub base_color_texture: Option<Handle<Image>>,
    pub metallic: f32,
    pub roughness: f32,
    pub metallic_roughness_texture: Option<Handle<Image>>,
    pub normal_texture: Option<Handle<Image>>,
    pub occlusion_texture: Option<Handle<Image>>,
    pub emissive: [f32; 3],
    pub emissive_texture: Option<Handle<Image>>,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    /// Свой стиль поверхности; `None` — как у камеры.
    pub shading: Option<Shading>,
}

impl Asset for Material {}

impl Default for Material {
    /// Белый матовый неметалл — как материал по умолчанию в glTF.
    fn default() -> Self {
        Self {
            name: String::new(),
            base_color: [1.0; 4],
            base_color_texture: None,
            metallic: 1.0,
            roughness: 1.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            occlusion_texture: None,
            emissive: [0.0; 3],
            emissive_texture: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            shading: None,
        }
    }
}

/// Узел иерархии сцены.
#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub children: Vec<usize>,
}

/// Скелет: узлы-кости.
#[derive(Debug, Clone)]
pub struct Skin {
    pub name: String,
    pub joints: Vec<usize>,
    /// Обратные матрицы привязки: переводят вершину из пространства меша в пространство кости.
    pub inverse_bind_matrices: Vec<engine_math::Mat4>,
}

/// Загруженный файл glTF.
#[derive(Debug, Clone, TypePath)]
pub struct Gltf {
    pub meshes: Vec<Handle<Mesh>>,
    pub materials: Vec<Handle<Material>>,
    pub images: Vec<Handle<Image>>,
    pub nodes: Vec<Node>,
    pub skins: Vec<Skin>,
    /// Корневые узлы каждой сцены.
    pub scenes: Vec<Vec<usize>>,
    pub default_scene: Option<usize>,
    /// Анимационные клипы (вложенные ресурсы `файл.glb#Animation0`).
    pub animations: Vec<Handle<AnimationClip>>,
    /// Скелет файла (`файл.glb#Skeleton`): суставы всех skin и узлы, которые двигают клипы.
    /// `None`, если в файле нет ни skin, ни анимаций.
    pub skeleton: Option<Handle<Skeleton>>,
    /// Узел каждой кости скелета: индекс кости → индекс в `nodes`.
    pub bone_nodes: Vec<usize>,
}

impl Asset for Gltf {}

#[derive(Debug)]
pub struct GltfLoader;

impl AssetLoader for GltfLoader {
    type Asset = Gltf;

    fn extensions(&self) -> &[&'static str] {
        &["gltf", "glb"]
    }

    fn load<'a>(
        &'a self,
        bytes: Bytes,
        ctx: &'a mut LoadContext,
    ) -> BoxedFuture<'a, Result<Gltf, AssetError>> {
        Box::pin(async move { load_gltf(&bytes, ctx).await })
    }
}

async fn load_gltf(bytes: &[u8], ctx: &mut LoadContext) -> Result<Gltf, AssetError> {
    let path = ctx.path().clone();
    let gltf::Gltf { document, blob } =
        gltf::Gltf::from_slice(bytes).map_err(|e| AssetError::format(&path, e))?;

    let buffers = read_buffers(&document, blob, ctx).await?;
    let images = load_images(&document, &buffers, ctx)?;
    let materials = read_materials(&document, &images)
        .into_iter()
        .enumerate()
        .map(|(index, material)| ctx.add_labeled(&format!("Material{index}"), material))
        .collect();
    let meshes = read_meshes(&document, &buffers, ctx)?;
    let nodes = read_nodes(&document);
    let mut animations = read_animations(&document, &buffers);
    let (skeleton, bone_nodes) = read_skeleton(&document, &nodes, &animations);
    // Сжатие клипов по скелету файла (АН-17): допуск — доля его роста
    let error = crate::ASSETS_CLIP_ERROR.get();
    if let Some(skeleton) = skeleton.as_ref().filter(|_| error > 0.0) {
        let max_error = error * super::compress::skeleton_height(skeleton);
        for clip in &mut animations {
            *clip = super::compress::compress(
                clip,
                skeleton,
                max_error,
                crate::ASSETS_CLIP_QUANTIZE.get(),
            );
        }
    }

    Ok(Gltf {
        meshes,
        materials,
        images,
        nodes,
        skins: document
            .skins()
            .map(|skin| {
                let reader = skin.reader(|buffer| buffers.get(buffer.index()).map(|b| &b[..]));
                Skin {
                    name: skin.name().unwrap_or_default().to_owned(),
                    joints: skin.joints().map(|j| j.index()).collect(),
                    inverse_bind_matrices: reader
                        .read_inverse_bind_matrices()
                        .map(|m| {
                            m.map(|c| engine_math::Mat4::from_cols_array_2d(&c))
                                .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect(),
        scenes: document
            .scenes()
            .map(|scene| scene.nodes().map(|n| n.index()).collect())
            .collect(),
        default_scene: document.default_scene().map(|s| s.index()),
        animations: animations
            .into_iter()
            .enumerate()
            .map(|(index, clip)| ctx.add_labeled(&format!("Animation{index}"), clip))
            .collect(),
        skeleton: skeleton.map(|skeleton| ctx.add_labeled("Skeleton", skeleton)),
        bone_nodes,
    })
}

/// Буферы: встроенный блок `.glb` или внешние `.bin`.
async fn read_buffers(
    document: &gltf::Document,
    blob: Option<Vec<u8>>,
    ctx: &mut LoadContext,
) -> Result<Vec<Bytes>, AssetError> {
    let mut buffers = Vec::with_capacity(document.buffers().len());
    for buffer in document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => blob
                .as_deref()
                .map(Bytes::from)
                .ok_or_else(|| AssetError::format(ctx.path(), "нет бинарного блока glb"))?,
            gltf::buffer::Source::Uri(uri) if uri.starts_with("data:") => {
                return Err(AssetError::format(
                    ctx.path(),
                    "встроенные data: URI не поддерживаются — используйте .glb",
                ));
            }
            gltf::buffer::Source::Uri(uri) => ctx.read(&decode_uri(uri)).await?,
        };
        buffers.push(data);
    }
    Ok(buffers)
}

/// Изображения: встроенные декодируются сразу, внешние грузятся отдельными ресурсами.
/// Цветовое пространство — по тому, как текстура используется в материалах.
fn load_images(
    document: &gltf::Document,
    buffers: &[Bytes],
    ctx: &mut LoadContext,
) -> Result<Vec<Handle<Image>>, AssetError> {
    let linear = linear_images(document);
    let mut images = Vec::new();
    for image in document.images() {
        let color_space = if linear.contains(&image.index()) {
            ColorSpace::Linear
        } else {
            ColorSpace::Srgb
        };
        let handle = match image.source() {
            gltf::image::Source::View { view, .. } => {
                let buffer = &buffers[view.buffer().index()];
                let data = &buffer[view.offset()..view.offset() + view.length()];
                let decoded = if super::ktx2::is_ktx2(data) {
                    Image::decode_ktx2(data, Some(color_space))
                } else {
                    Image::decode(data, color_space)
                }
                .map_err(|e| AssetError::format(ctx.path(), e))?;
                ctx.add_labeled(&format!("Image{}", image.index()), decoded)
            }
            // TODO(R-08): цветовое пространство для внешних текстур (сейчас всегда sRGB)
            gltf::image::Source::Uri { uri, .. } => ctx.load::<Image>(&decode_uri(uri)),
        };
        images.push(handle);
    }
    Ok(images)
}

fn read_materials(document: &gltf::Document, images: &[Handle<Image>]) -> Vec<Material> {
    let image = |texture: gltf::Texture<'_>| images[texture.source().index()].clone();
    document
        .materials()
        .map(|material| {
            let pbr = material.pbr_metallic_roughness();
            Material {
                name: material.name().unwrap_or_default().to_owned(),
                base_color: pbr.base_color_factor(),
                base_color_texture: pbr.base_color_texture().map(|t| image(t.texture())),
                metallic: pbr.metallic_factor(),
                roughness: pbr.roughness_factor(),
                metallic_roughness_texture: pbr
                    .metallic_roughness_texture()
                    .map(|t| image(t.texture())),
                normal_texture: material.normal_texture().map(|t| image(t.texture())),
                occlusion_texture: material.occlusion_texture().map(|t| image(t.texture())),
                emissive: material.emissive_factor(),
                emissive_texture: material.emissive_texture().map(|t| image(t.texture())),
                alpha_mode: match material.alpha_mode() {
                    gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    gltf::material::AlphaMode::Mask => AlphaMode::Mask(
                        (material.alpha_cutoff().unwrap_or(0.5).clamp(0.0, 1.0) * 255.0) as u8,
                    ),
                    gltf::material::AlphaMode::Blend => AlphaMode::Blend,
                },
                double_sided: material.double_sided(),
                shading: None,
            }
        })
        .collect()
}

fn read_meshes(
    document: &gltf::Document,
    buffers: &[Bytes],
    ctx: &mut LoadContext,
) -> Result<Vec<Handle<Mesh>>, AssetError> {
    let mut meshes = Vec::new();
    for mesh in document.meshes() {
        let mut primitives = Vec::new();
        for primitive in mesh.primitives() {
            // [Rust] Замыкание даёт ридеру доступ к буферам по индексу
            let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|b| &b[..]));
            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| AssetError::format(ctx.path(), "у примитива нет позиций"))?
                .collect();
            let indices = reader.read_indices().map_or_else(
                || (0..u32::try_from(positions.len()).unwrap_or(u32::MAX)).collect(),
                |indices| indices.into_u32().collect(),
            );
            let bounds = Aabb::from_points(positions.iter().map(|p| Vec3::from_array(*p)));
            let morph_targets = reader
                .read_morph_targets()
                .map(|(positions, normals, _)| MorphTarget {
                    positions: positions.map(Iterator::collect).unwrap_or_default(),
                    normals: normals.map(Iterator::collect).unwrap_or_default(),
                })
                .collect();
            primitives.push(Primitive {
                bounds,
                morph_targets,
                normals: reader
                    .read_normals()
                    .map(Iterator::collect)
                    .unwrap_or_default(),
                tangents: reader
                    .read_tangents()
                    .map(Iterator::collect)
                    .unwrap_or_default(),
                uvs: reader
                    .read_tex_coords(0)
                    .map(|uv| uv.into_f32().collect())
                    .unwrap_or_default(),
                joints: reader
                    .read_joints(0)
                    .map(|j| j.into_u16().collect())
                    .unwrap_or_default(),
                weights: reader
                    .read_weights(0)
                    .map(|w| w.into_f32().collect())
                    .unwrap_or_default(),
                positions,
                indices,
                material: primitive.material().index(),
            });
        }
        let name = mesh.name().unwrap_or_default().to_owned();
        let targets = primitives
            .iter()
            .map(|p| p.morph_targets.len())
            .max()
            .unwrap_or(0);
        // Веса по умолчанию — из меша; нет их — все формы выключены
        let mut morph_weights = mesh.weights().map(<[f32]>::to_vec).unwrap_or_default();
        morph_weights.resize(targets, 0.0);
        let mesh_value = Mesh {
            name,
            primitives,
            morph_weights,
        };
        meshes.push(ctx.add_labeled(&format!("Mesh{}", mesh.index()), mesh_value));
    }
    Ok(meshes)
}

fn read_animations(document: &gltf::Document, buffers: &[Bytes]) -> Vec<AnimationClip> {
    use gltf::animation::util::ReadOutputs;
    document
        .animations()
        .map(|animation| {
            let mut clip = AnimationClip::new(animation.name().unwrap_or_default());
            for channel in animation.channels() {
                let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(|b| &b[..]));
                let (Some(inputs), Some(outputs)) = (reader.read_inputs(), reader.read_outputs())
                else {
                    continue;
                };
                let times: Vec<f32> = inputs.collect();
                let interpolation = match channel.sampler().interpolation() {
                    gltf::animation::Interpolation::Step => Interpolation::Step,
                    gltf::animation::Interpolation::Linear => Interpolation::Linear,
                    gltf::animation::Interpolation::CubicSpline => Interpolation::CubicSpline,
                };
                let curve = match outputs {
                    ReadOutputs::Translations(v) => BoneCurve::Translation(Keys::new(
                        times,
                        v.map(Vec3::from_array).collect(),
                        interpolation,
                    )),
                    ReadOutputs::Scales(v) => BoneCurve::Scale(Keys::new(
                        times,
                        v.map(Vec3::from_array).collect(),
                        interpolation,
                    )),
                    ReadOutputs::Rotations(v) => BoneCurve::Rotation(Keys::new(
                        times,
                        v.into_f32().map(Quat::from_array).collect(),
                        interpolation,
                    )),
                    ReadOutputs::MorphTargetWeights(weights) => {
                        let values: Vec<f32> = weights.into_f32().collect();
                        let per_key = if interpolation == Interpolation::CubicSpline {
                            3
                        } else {
                            1
                        };
                        let targets = values.len() / (times.len() * per_key).max(1);
                        clip = clip.with_morph(MorphTrack {
                            node: bone_name(&channel.target().node()),
                            targets,
                            times,
                            values,
                            interpolation,
                        });
                        continue;
                    }
                };
                clip = clip.with_bone(BoneTrack {
                    bone: bone_name(&channel.target().node()),
                    curve,
                });
            }
            clip
        })
        .collect()
}

/// Имя кости — имя узла. У безымянного — `#индекс`: такой клип найдёт кость только
/// в своём файле.
fn bone_name(node: &gltf::Node) -> String {
    match node.name() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => format!("#{}", node.index()),
    }
}

/// Скелет файла: суставы всех skin и узлы, которые двигают клипы. Порядок — обход иерархии
/// в глубину, поэтому родитель раньше потомка. Родитель кости — ближайший предок-кость.
fn read_skeleton(
    document: &gltf::Document,
    nodes: &[Node],
    clips: &[AnimationClip],
) -> (Option<Skeleton>, Vec<usize>) {
    // Узлы с дорожкой весов морфов — тоже «кости»: так проигрыватель находит их сущности
    let animated: HashSet<&str> = clips
        .iter()
        .flat_map(|clip| {
            let bones = clip.bones.iter().map(|track| track.bone.as_str());
            bones.chain(clip.morphs.iter().map(|track| track.node.as_str()))
        })
        .collect();
    let names: Vec<String> = document.nodes().map(|node| bone_name(&node)).collect();
    let mut is_bone: Vec<bool> = names
        .iter()
        .map(|n| animated.contains(n.as_str()))
        .collect();
    for skin in document.skins() {
        for joint in skin.joints() {
            is_bone[joint.index()] = true;
        }
    }
    if !is_bone.contains(&true) {
        return (None, Vec::new());
    }

    let mut has_parent = vec![false; nodes.len()];
    for node in nodes {
        for &child in &node.children {
            has_parent[child] = true;
        }
    }
    let mut bone_nodes = Vec::new();
    let mut parents = Vec::new();
    // Стек обхода: (узел, ближайший предок-кость)
    let mut stack: Vec<(usize, Option<u16>)> = (0..nodes.len())
        .rev()
        .filter(|&n| !has_parent[n])
        .map(|n| (n, None))
        .collect();
    while let Some((node, parent)) = stack.pop() {
        let mut nearest = parent;
        if is_bone[node] {
            let Ok(index) = u16::try_from(bone_nodes.len()) else {
                break; // больше 65 535 костей не бывает
            };
            bone_nodes.push(node);
            parents.push(parent);
            nearest = Some(index);
        }
        for &child in nodes[node].children.iter().rev() {
            stack.push((child, nearest));
        }
    }
    let skeleton = Skeleton::new(bone_nodes.iter().zip(parents).map(|(&node, parent)| {
        let n = &nodes[node];
        let rest = BoneTransform {
            translation: n.translation,
            rotation: n.rotation,
            scale: n.scale,
        };
        (names[node].clone(), parent, rest)
    }));
    (Some(skeleton), bone_nodes)
}

fn read_nodes(document: &gltf::Document) -> Vec<Node> {
    document
        .nodes()
        .map(|node| {
            let (translation, rotation, scale) = node.transform().decomposed();
            Node {
                name: node.name().unwrap_or_default().to_owned(),
                translation: Vec3::from_array(translation),
                rotation: Quat::from_array(rotation),
                scale: Vec3::from_array(scale),
                mesh: node.mesh().map(|m| m.index()),
                skin: node.skin().map(|s| s.index()),
                children: node.children().map(|c| c.index()).collect(),
            }
        })
        .collect()
}

/// Изображения, которые хранят данные, а не цвет: нормали, металличность, затенение.
fn linear_images(document: &gltf::Document) -> HashSet<usize> {
    let mut linear = HashSet::new();
    for material in document.materials() {
        let mut add = |texture: gltf::Texture<'_>| {
            linear.insert(texture.source().index());
        };
        if let Some(t) = material.normal_texture() {
            add(t.texture());
        }
        if let Some(t) = material.occlusion_texture() {
            add(t.texture());
        }
        if let Some(t) = material
            .pbr_metallic_roughness()
            .metallic_roughness_texture()
        {
            add(t.texture());
        }
    }
    linear
}

/// URI в glTF кодируются как URL: пробел — `%20`.
fn decode_uri(uri: &str) -> String {
    let mut out = Vec::with_capacity(uri.len());
    let bytes = uri.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&uri[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каждый треугольник обходится против часовой стрелки, если смотреть снаружи:
    /// векторное произведение рёбер смотрит туда же, куда нормаль.
    fn assert_outward(mesh: &Mesh) {
        let p = &mesh.primitives[0];
        for t in p.indices.chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(p.positions[i as usize]));
            let face = (b - a).cross(c - a);
            if face.length() < 1e-6 {
                continue; // вырожденный треугольник у полюса сферы
            }
            let normal = Vec3::from_array(p.normals[t[0] as usize]);
            assert!(
                face.dot(normal) > 0.0,
                "{}: треугольник {t:?} вывернут",
                mesh.name
            );
        }
    }

    #[test]
    fn generated_meshes_face_outward() {
        let cube = Mesh::cuboid(Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(cube.triangle_count(), 12);
        assert_eq!(cube.primitives[0].bounds.max, Vec3::new(1.0, 2.0, 3.0));
        assert_outward(&cube);
        let sphere = Mesh::sphere(0.5, 16, 8);
        assert_outward(&sphere);
        assert!((sphere.primitives[0].bounds.max.y - 0.5).abs() < 1e-5);
        assert_outward(&Mesh::plane(2.0));
        // Капсула: радиус 0.3, цилиндр 1.0 — от −0.8 до 0.8, шире радиуса не бывает
        let capsule = Mesh::capsule(0.3, 1.0, 16, 7);
        assert_outward(&capsule);
        let bounds = capsule.primitives[0].bounds;
        assert!((bounds.max.y - 0.8).abs() < 1e-5 && (bounds.min.y + 0.8).abs() < 1e-5);
        assert!((bounds.max.x - 0.3).abs() < 1e-5);
    }

    /// АН-15: куб с двумя формами — сдвиги вершин, веса по умолчанию и дорожка весов клипа.
    #[test]
    fn morph_cube_loads_targets_and_weights() {
        use crate::formats::{AnimationClip, Skeleton};
        use crate::{AssetPlugin, AssetServer, Assets};
        use engine_core::{App, CVarSource, CVars};

        let mut app = App::new();
        app.world_mut()
            .resource_mut::<CVars>()
            .set("assets.root", "../../assets", CVarSource::LaunchArguments)
            .unwrap();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin);
        app.update();
        let gltf = app
            .world()
            .resource::<AssetServer>()
            .load::<Gltf>("models/khronos/AnimatedMorphCube/AnimatedMorphCube.glb");
        for _ in 0..2000 {
            app.update();
            let server = app.world().resource::<AssetServer>();
            if matches!(
                server.is_loaded_with_dependencies(gltf.untyped_id()),
                Ok(true)
            ) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let world = app.world();
        let gltf = world.resource::<Assets<Gltf>>().get_loaded(&gltf).unwrap();
        let mesh = world
            .resource::<Assets<Mesh>>()
            .get_loaded(&gltf.meshes[0])
            .unwrap();
        let primitive = &mesh.primitives[0];
        assert_eq!(mesh.morph_count(), 2);
        assert_eq!(mesh.morph_weights, [0.0, 0.0]);
        for target in &primitive.morph_targets {
            assert_eq!(target.positions.len(), primitive.positions.len());
            assert_eq!(target.normals.len(), primitive.positions.len());
            assert!(
                target
                    .positions
                    .iter()
                    .any(|d| d.iter().any(|v| v.abs() > 1e-4)),
                "форма сдвигает вершины"
            );
        }
        let clip = world
            .resource::<Assets<AnimationClip>>()
            .get_loaded(&gltf.animations[0])
            .unwrap();
        assert_eq!(clip.morphs.len(), 1);
        let track = &clip.morphs[0];
        assert_eq!(
            (track.node.as_str(), track.targets),
            ("AnimatedMorphCube", 2)
        );
        // Где-то посреди клипа хоть одна форма включена
        let mut cursor = 0;
        let mut weights = [0.0_f32; 2];
        let largest = (0..=20_u8)
            .map(|i| {
                weights = [0.0; 2];
                track.sample_into(
                    clip.duration * f32::from(i) / 20.0,
                    &mut cursor,
                    1.0,
                    &mut weights,
                );
                weights[0].max(weights[1])
            })
            .fold(0.0_f32, f32::max);
        assert!(largest > 0.5, "{largest}");
        // Узел с весами — кость скелета: проигрыватель найдёт его сущность
        let skeleton = world
            .resource::<Assets<Skeleton>>()
            .get_loaded(gltf.skeleton.as_ref().unwrap())
            .unwrap();
        assert!(skeleton.bone("AnimatedMorphCube").is_some());
    }
}
