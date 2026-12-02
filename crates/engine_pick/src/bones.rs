//! Рамки костей скелетного меша: для каждой кости — AABB вершин, которые она ведёт сильнее
//! всех, в пространстве самой кости (поза привязки). В кадре коробка повторяет кость: луч
//! переводится в её пространство обратной мировой матрицей. Считается один раз на меш.

use std::collections::HashMap;

use engine_assets::formats::Mesh;
use engine_assets::{AssetId, Assets};
use engine_ecs::prelude::*;
use engine_math::{Aabb, Mat4, Vec3};
use engine_scene::{Mesh3d, SkinnedMesh};

/// Рамки костей по мешам. Индекс — номер кости в `SkinnedMesh::joints`; пустая — кость без
/// своих вершин.
#[derive(Resource, Debug, Default)]
pub struct BoneBoxes(HashMap<AssetId<Mesh>, Vec<Aabb>>);

impl BoneBoxes {
    pub fn get(&self, mesh: AssetId<Mesh>) -> Option<&[Aabb]> {
        self.0.get(&mesh).map(Vec::as_slice)
    }
}

pub(crate) fn update_bone_boxes(
    meshes: Option<Res<Assets<Mesh>>>,
    skinned: Query<(&Mesh3d, &SkinnedMesh)>,
    mut boxes: ResMut<BoneBoxes>,
) {
    let Some(meshes) = meshes else {
        return;
    };
    for (mesh3d, skin) in &skinned {
        let id = mesh3d.mesh.id();
        if boxes.0.contains_key(&id) {
            continue;
        }
        let Some(mesh) = meshes.get_loaded(&mesh3d.mesh) else {
            continue;
        };
        boxes
            .0
            .insert(id, bone_boxes(mesh, &skin.inverse_bind_matrices));
    }
}

/// Вершина достаётся кости с наибольшим весом и кладётся в её пространство.
pub(crate) fn bone_boxes(mesh: &Mesh, inverse_bind: &[Mat4]) -> Vec<Aabb> {
    let mut boxes = vec![Aabb::EMPTY; inverse_bind.len()];
    for primitive in &mesh.primitives {
        for ((position, joints), weights) in primitive
            .positions
            .iter()
            .zip(&primitive.joints)
            .zip(&primitive.weights)
        {
            let strongest = (0..4)
                .max_by(|&a, &b| weights[a].total_cmp(&weights[b]))
                .unwrap_or(0);
            let joint = usize::from(joints[strongest]);
            let (Some(slot), Some(bind)) = (boxes.get_mut(joint), inverse_bind.get(joint)) else {
                continue;
            };
            let local = bind.transform_point3(Vec3::from(*position));
            *slot = slot.union(&Aabb {
                min: local,
                max: local,
            });
        }
    }
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::formats::Primitive;

    #[test]
    fn vertices_go_to_the_strongest_joint_in_its_space() {
        let primitive = Primitive {
            positions: vec![
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 2.0, 0.0],
                [0.0, 3.0, 0.0],
            ],
            joints: vec![[0, 1, 0, 0], [0, 1, 0, 0], [1, 0, 0, 0], [1, 0, 0, 0]],
            weights: vec![
                [0.9, 0.1, 0.0, 0.0],
                [0.6, 0.4, 0.0, 0.0],
                [0.7, 0.3, 0.0, 0.0],
                [1.0, 0.0, 0.0, 0.0],
            ],
            normals: Vec::new(),
            tangents: Vec::new(),
            uvs: Vec::new(),
            indices: Vec::new(),
            material: None,
            bounds: Aabb::EMPTY,
            morph_targets: Vec::new(),
        };
        let mesh = Mesh {
            name: String::new(),
            primitives: vec![primitive],
            morph_weights: Vec::new(),
        };
        // Кость 1 начинается на высоте 2: её пространство сдвинуто вниз на 2
        let inverse_bind = [
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::new(0.0, -2.0, 0.0)),
        ];
        let boxes = bone_boxes(&mesh, &inverse_bind);
        assert_eq!(boxes[0].min, Vec3::ZERO);
        assert_eq!(boxes[0].max, Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(boxes[1].min, Vec3::ZERO);
        assert_eq!(boxes[1].max, Vec3::new(0.0, 1.0, 0.0));
    }
}
