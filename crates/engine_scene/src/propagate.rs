use engine_ecs::prelude::*;

use crate::{GlobalTransform, Transform, TransformTreeChanged, Visibility};

type Nodes<'w, 's> = Query<
    'w,
    's,
    (
        Ref<'static, Transform>,
        &'static mut GlobalTransform,
        &'static mut TransformTreeChanged,
        Ref<'static, ChildOf>,
    ),
>;

type Roots<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Ref<'static, Transform>,
        &'static mut GlobalTransform,
        &'static mut TransformTreeChanged,
        Option<&'static Children>,
    ),
    Without<ChildOf>,
>;

/// Сдвинувшиеся узлы с родителем: свой трансформ, новый или другой родитель.
type Moved = Or<(Changed<Transform>, Changed<ChildOf>)>;
type MovedNodes<'w, 's> = Query<'w, 's, &'static ChildOf, Moved>;

/// Мировые матрицы: от корней иерархии к листьям. Публичная — для бенчмарков, тестов и
/// порядка систем (`.after(propagate_transforms)`).
///
/// Сначала сдвинувшиеся узлы помечаются вместе с предками ([`TransformTreeChanged`]), затем
/// корни идут параллельно, и каждый поток обходит только помеченные ветки своего поддерева:
/// неподвижные поддеревья (дальние персонажи, которых LOD не обновил, статичные модели) не
/// пересчитываются (Б-21). Если сдвинулась половина узлов и больше, пометка дороже обхода —
/// тогда пересчитывается всё.
pub fn propagate_transforms(
    mut roots: Roots,
    mut nodes: Nodes,
    moved: MovedNodes,
    mut orphaned: RemovedComponents<ChildOf>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    // Родители сдвинувшихся узлов этого кадра; буфер переиспользуется
    mut moved_parents: Local<Vec<Entity>>,
) {
    let _zone = tracing::trace_span!("propagate_transforms").entered();
    // Сдвинулась большая часть узлов (вся толпа без LOD) — пометка не окупается: она
    // последовательная, а полный обход параллельный. Тогда пересчитывается всё
    let limit = (nodes.iter().len() / 2).max(1024);
    moved_parents.clear();
    moved_parents.extend(moved.iter().take(limit).map(ChildOf::parent));
    let everything = moved_parents.len() >= limit;
    if everything {
        orphaned.clear();
    } else {
        mark_moved(&mut roots, &mut nodes, &moved_parents, &mut orphaned);
    }
    roots
        .par_iter_mut()
        .for_each(|(root, transform, mut global, mut tree, root_children)| {
            let own = everything || tree.own || transform.is_changed();
            if !own && !tree.subtree {
                return; // ни корень, ни что-то под ним не двигались
            }
            if tree.own || tree.subtree {
                *tree = TransformTreeChanged::default();
            }
            if own {
                global.0 = transform.to_matrix();
            }
            let matrix = global.0;
            for &child in root_children.into_iter().flatten() {
                propagate_recursive(root, child, &matrix, own, &nodes, &parents, &children);
            }
        });
}

/// Метки предков сдвинувшихся узлов (`subtree`) — до первого уже помеченного. Свой сдвиг
/// узла распространение видит само (`Ref::is_changed`), метка на самом узле нужна только
/// корню, который стал корнем, потеряв родителя (`own`). На шаг вверх — один поиск сущности:
/// родитель приходит вместе с меткой.
fn mark_moved(
    roots: &mut Roots,
    nodes: &mut Nodes,
    moved_parents: &[Entity],
    orphaned: &mut RemovedComponents<ChildOf>,
) {
    for entity in orphaned.read() {
        if let Ok((_, _, _, mut tree, _)) = roots.get_mut(entity) {
            set(&mut tree, true);
        }
    }
    for &first in moved_parents {
        let mut parent = Some(first);
        while let Some(current) = parent {
            // Выше уже помечено — дальше не идём; корень иерархии — последний шаг
            parent = if let Ok((_, _, mut tree, child_of)) = nodes.get_mut(current) {
                set(&mut tree, false).then(|| child_of.parent())
            } else {
                if let Ok((_, _, _, mut tree, _)) = roots.get_mut(current) {
                    set(&mut tree, false);
                }
                None
            };
        }
    }
}

/// Ставит `own` или `subtree`; `true` — метки не было. Запись — только когда метка
/// меняется: запись сама по себе отмечает компонент изменённым.
// [Rust] `impl DerefMut` — сюда приходит обёртка ECS `Mut<T>`: чтение через неё компонент
// изменённым не отмечает, запись — отмечает
fn set(tree: &mut impl std::ops::DerefMut<Target = TransformTreeChanged>, own: bool) -> bool {
    let already = if own { tree.own } else { tree.subtree };
    if !already {
        if own {
            tree.own = true;
        } else {
            tree.subtree = true;
        }
    }
    !already
}

// [Rust] Дети читаются отдельным запросом: `Children` не входит в `nodes`, поэтому список
// детей можно обходить, пока меняются трансформы, — без копии списка на каждом узле.
/// `parent_moved` — матрица родителя изменилась: пересчитать всё поддерево.
fn propagate_recursive(
    parent: Entity,
    entity: Entity,
    parent_matrix: &engine_math::Mat4,
    parent_moved: bool,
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
    let Ok((transform, mut global, mut tree, child_of)) = (unsafe { nodes.get_unchecked(entity) })
    else {
        return;
    };
    let own = transform.is_changed() || child_of.is_changed();
    // Ни сам узел, ни родитель, ни что-то ниже не двигались — поддерево не трогаем
    if !parent_moved && !own && !tree.subtree {
        return;
    }
    let moved = parent_moved || own;
    if tree.subtree {
        tree.subtree = false;
    }
    if moved {
        global.0 = *parent_matrix * transform.to_matrix();
    }
    let matrix = global.0;
    if let Ok(list) = children.get(entity) {
        for &child in list {
            propagate_recursive(entity, child, &matrix, moved, nodes, parents, children);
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

    /// Два «персонажа» (корень → кость → кость) — один шевелит кость, другой стоит.
    fn two_trees() -> (App, [Entity; 3], [Entity; 3]) {
        let mut app = App::new();
        app.add_systems(Stage::PostUpdate, propagate_transforms);
        let mut tree = |x: f32| {
            let world = app.world_mut();
            let root = world.spawn(Transform::from_xyz(x, 0.0, 0.0)).id();
            let bone = world
                .spawn((Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(root)))
                .id();
            let tip = world
                .spawn((Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(bone)))
                .id();
            [root, bone, tip]
        };
        let (a, b) = (tree(0.0), tree(10.0));
        app.update();
        (app, a, b)
    }

    fn position(app: &App, entity: Entity) -> Vec3 {
        app.world()
            .get::<GlobalTransform>(entity)
            .unwrap()
            .translation()
    }

    /// Кадр; возвращает, кому система переписала мировую матрицу.
    fn update(app: &mut App, entities: &[Entity]) -> Vec<bool> {
        let before = app.world_mut().change_tick();
        app.update();
        let world = app.world_mut();
        let now = world.change_tick();
        entities
            .iter()
            .map(|&e| {
                world
                    .entity(e)
                    .get_ref::<GlobalTransform>()
                    .unwrap()
                    .last_changed()
                    .is_newer_than(before, now)
            })
            .collect()
    }

    #[test]
    fn only_moved_branches_are_recomputed() {
        let (mut app, a, b) = two_trees();
        let all = [a, b].concat();
        app.world_mut()
            .get_mut::<Transform>(a[1])
            .unwrap()
            .translation
            .x = 2.0;
        let written = update(&mut app, &all);
        assert_eq!(position(&app, a[1]), Vec3::new(2.0, 1.0, 0.0));
        assert_eq!(
            position(&app, a[2]),
            Vec3::new(2.0, 2.0, 0.0),
            "лист за костью"
        );
        assert_eq!(
            written,
            [false, true, true, false, false, false],
            "пересчитаны кость и лист; корень и второе дерево — нет"
        );
        // Кадр без изменений — ничего не пересчитывается, метки сняты
        assert_eq!(update(&mut app, &all), [false; 6]);
    }

    #[test]
    fn moved_root_moves_whole_tree() {
        let (mut app, a, _) = two_trees();
        app.world_mut()
            .get_mut::<Transform>(a[0])
            .unwrap()
            .translation
            .z = 5.0;
        app.update();
        assert_eq!(position(&app, a[2]), Vec3::new(0.0, 2.0, 5.0));
    }

    #[test]
    fn reparenting_and_orphaning_are_recomputed() {
        let (mut app, a, b) = two_trees();
        // Лист первого дерева — к кости второго
        app.world_mut().entity_mut(a[2]).insert(ChildOf(b[1]));
        app.update();
        assert_eq!(position(&app, a[2]), Vec3::new(10.0, 2.0, 0.0));
        // Без родителя — его трансформ становится мировым
        app.world_mut().entity_mut(a[2]).remove::<ChildOf>();
        app.update();
        assert_eq!(position(&app, a[2]), Vec3::new(0.0, 1.0, 0.0));
        // Удалённая кость не ломает пометку предков
        app.world_mut().despawn(b[2]);
        app.world_mut()
            .get_mut::<Transform>(b[1])
            .unwrap()
            .translation
            .x = 1.0;
        app.update();
        assert_eq!(position(&app, b[1]), Vec3::new(11.0, 1.0, 0.0));
    }
}
