use engine_ecs::prelude::*;

use crate::{GlobalTransform, Transform, Visibility};

type Nodes<'w, 's> =
    Query<'w, 's, (&'static Transform, &'static mut GlobalTransform), With<ChildOf>>;

/// Мировые матрицы: от корней иерархии к листьям. Публичная — для бенчмарков и тестов.
///
/// Корни идут параллельно, каждый поток обходит своё поддерево.
pub fn propagate_transforms(
    mut roots: Query<
        (Entity, &Transform, &mut GlobalTransform, Option<&Children>),
        Without<ChildOf>,
    >,
    nodes: Nodes,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
) {
    let _zone = tracing::trace_span!("propagate_transforms").entered();
    roots
        .par_iter_mut()
        .for_each(|(root, transform, mut global, root_children)| {
            let matrix = transform.to_matrix();
            global.0 = matrix;
            for &child in root_children.into_iter().flatten() {
                propagate_recursive(root, child, &matrix, &nodes, &parents, &children);
            }
        });
}

// [Rust] Дети читаются отдельным запросом: `Children` не входит в `nodes`, поэтому список
// детей можно обходить, пока меняются трансформы, — без копии списка на каждом узле.
fn propagate_recursive(
    parent: Entity,
    entity: Entity,
    parent_matrix: &engine_math::Mat4,
    nodes: &Nodes,
    parents: &Query<&ChildOf>,
    children: &Query<&Children>,
) {
    // Сущность меняет только тот, кто пришёл от её настоящего родителя. Список детей и
    // `ChildOf` могут разойтись лишь при ошибке в иерархии — тогда лучше упасть, чем
    // дать двум потокам писать в одну сущность.
    let Ok(child_of) = parents.get(entity) else {
        return;
    };
    assert_eq!(
        child_of.parent(),
        parent,
        "иерархия сломана: {entity} в списке детей {parent}, но его родитель другой"
    );
    // SAFETY: у сущности один родитель (`ChildOf`), и это `parent` — проверено выше.
    // Обход идёт от корней вниз, корень обходит один поток, поэтому до этой сущности
    // доходит ровно один вызов, и изменяемая ссылка на её `GlobalTransform` одна.
    // Корни (`Without<ChildOf>`) в `nodes` не входят — с запросом корней не пересекаемся.
    #[allow(unsafe_code)]
    let Ok((transform, mut global)) = (unsafe { nodes.get_unchecked(entity) }) else {
        return;
    };
    let matrix = *parent_matrix * transform.to_matrix();
    global.0 = matrix;
    if let Ok(list) = children.get(entity) {
        for &child in list {
            propagate_recursive(entity, child, &matrix, nodes, parents, children);
        }
    }
}

/// Видимость с учётом предков — для рендера.
pub fn is_visible(entity: Entity, visibility: &Query<(&Visibility, Option<&ChildOf>)>) -> bool {
    let mut current = Some(entity);
    while let Some(entity) = current {
        let Ok((visible, parent)) = visibility.get(entity) else {
            return true;
        };
        if !visible.0 {
            return false;
        }
        current = parent.map(ChildOf::parent);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{App, Stage};
    use engine_math::Vec3;

    #[test]
    fn children_follow_parents() {
        let mut app = App::new();
        app.add_systems(Stage::PostUpdate, propagate_transforms);
        let parent = app
            .world_mut()
            .spawn(Transform::from_xyz(10.0, 0.0, 0.0))
            .id();
        let child = app
            .world_mut()
            .spawn((Transform::from_xyz(0.0, 5.0, 0.0), ChildOf(parent)))
            .id();
        let grandchild = app
            .world_mut()
            .spawn((Transform::from_xyz(0.0, 0.0, 1.0), ChildOf(child)))
            .id();
        app.update();
        let world = app.world();
        let position = |e| world.get::<GlobalTransform>(e).unwrap().translation();
        assert_eq!(position(child), Vec3::new(10.0, 5.0, 0.0));
        assert_eq!(position(grandchild), Vec3::new(10.0, 5.0, 1.0));
    }
}
