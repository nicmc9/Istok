//! Скелет: кости, их иерархия и поза из файла. Клип ссылается на кости по имени, поэтому
//! играет на любой модели, у скелета которой те же имена (АН-02).

use std::collections::HashMap;

use engine_ecs::prelude::{TypePath, bevy_reflect};
use engine_math::{Quat, Vec3};

use crate::Asset;

/// Локальный трансформ кости относительно родителя.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoneTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for BoneTransform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

/// Скелет. Вложенный ресурс glTF: `файл.glb#Skeleton`.
///
/// Кости лежат массивами по порядку: родитель всегда раньше потомка, поэтому позу можно
/// собрать одним проходом от начала.
#[derive(Debug, Clone, TypePath)]
pub struct Skeleton {
    names: Vec<String>,
    /// Индекс родителя. `None` — корень скелета (выше в сцене могут быть другие узлы).
    parents: Vec<Option<u16>>,
    /// Поза из файла: локальные трансформы узлов. Обратные матрицы привязки — у `Skin`.
    rest_pose: Vec<BoneTransform>,
    by_name: HashMap<String, u16>,
}

impl Asset for Skeleton {}

impl Skeleton {
    /// Кости по порядку: имя, родитель, поза. Родитель обязан идти раньше потомка.
    /// Повторное имя: находится только первая кость с ним.
    ///
    /// # Panics
    /// Если родитель стоит не раньше кости или костей больше 65 535.
    pub fn new(bones: impl IntoIterator<Item = (String, Option<u16>, BoneTransform)>) -> Self {
        let mut skeleton = Self {
            names: Vec::new(),
            parents: Vec::new(),
            rest_pose: Vec::new(),
            by_name: HashMap::new(),
        };
        for (name, parent, rest) in bones {
            let index = u16::try_from(skeleton.names.len()).expect("не больше 65 535 костей");
            assert!(
                parent.is_none_or(|p| p < index),
                "родитель кости «{name}» должен идти раньше неё"
            );
            skeleton.by_name.entry(name.clone()).or_insert(index);
            skeleton.names.push(name);
            skeleton.parents.push(parent);
            skeleton.rest_pose.push(rest);
        }
        skeleton
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn parents(&self) -> &[Option<u16>] {
        &self.parents
    }

    pub fn rest_pose(&self) -> &[BoneTransform] {
        &self.rest_pose
    }

    /// Индекс кости по имени.
    pub fn bone(&self, name: &str) -> Option<u16> {
        self.by_name.get(name).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bone(name: &str, parent: Option<u16>) -> (String, Option<u16>, BoneTransform) {
        (name.to_owned(), parent, BoneTransform::default())
    }

    #[test]
    fn finds_bones_by_name() {
        let s = Skeleton::new([
            bone("hips", None),
            bone("spine", Some(0)),
            bone("spine", Some(1)),
        ]);
        assert_eq!(s.len(), 3);
        assert_eq!(s.bone("spine"), Some(1), "повтор имени — первая кость");
        assert_eq!(s.bone("head"), None);
        assert_eq!(s.parents(), &[None, Some(0), Some(1)]);
    }

    #[test]
    #[should_panic(expected = "раньше")]
    fn parent_goes_first() {
        let _ = Skeleton::new([bone("a", Some(1)), bone("b", None)]);
    }
}
