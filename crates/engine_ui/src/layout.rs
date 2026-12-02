//! Вёрстка (`PostUpdate`, после текста): [`UiNode`] → [`UiRect`].
//!
//! Два хода. Снизу вверх — размер «по содержимому» (`Val::Auto`): дети и текст. Сверху вниз —
//! места: корни — в безопасной зоне окна, дети — по раскладке родителя. Всё считается в точках,
//! в [`UiRect`] пишется в физических пикселях. Рабочие списки живут в ресурсе и переиспользуются:
//! в устоявшемся кадре вёрстка не выделяет память.

use engine_core::Window;
use engine_ecs::prelude::*;
use engine_math::Vec2;
use engine_scene::Visibility;
use engine_text::{Text, TextLayout, TextMode};

use engine_math::Mat4;
use engine_scene::{Camera, GlobalTransform};

use crate::{Align, Layout, UiNode, UiRect, UiScroll, UiWorldAnchor, Val};

/// Рабочие списки вёрстки.
#[derive(Resource, Default)]
pub(crate) struct LayoutScratch {
    /// Дети узлов по очереди: (слой, номер среди детей, сущность). Ход вниз дописывает в
    /// конец и обрезает обратно — один список на всё дерево.
    children: Vec<(i32, u32, Entity)>,
    roots: Vec<(i32, Entity)>,
    /// Ширина переноса текста, которую надо выставить (точки).
    wraps: Vec<(Entity, f32)>,
    /// Списки: сдвиг в пределах и высота содержимого (точки).
    scrolls: Vec<(Entity, f32, f32)>,
}

type Nodes<'w, 's> = Query<
    'w,
    's,
    (
        &'static UiNode,
        Option<&'static Children>,
        Option<&'static TextLayout>,
        Option<&'static Visibility>,
    ),
>;

/// Всё, что нужно ходу вниз.
struct Pass<'a, 'w, 's> {
    nodes: &'a Nodes<'w, 's>,
    texts: &'a Query<'w, 's, &'static mut Text>,
    scrolls: &'a Query<'w, 's, &'static mut UiScroll>,
    scale: f32,
    order: u32,
}

/// Расставляет все элементы интерфейса.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)] // параметры систем ECS
pub(crate) fn layout_ui(
    window: Res<Window>,
    nodes: Nodes,
    roots: Query<(Entity, Option<&ChildOf>), With<UiNode>>,
    mut rects: Query<&mut UiRect>,
    mut texts: Query<&'static mut Text>,
    mut scrolls: Query<&'static mut UiScroll>,
    anchors: Query<&UiWorldAnchor>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    targets: Query<&GlobalTransform>,
    mut scratch: ResMut<LayoutScratch>,
) {
    let _zone = tracing::trace_span!("layout_ui").entered();
    #[allow(clippy::cast_possible_truncation)]
    let scale = (window.scale_factor as f32).max(0.01);
    // Безопасная зона окна в точках
    #[allow(clippy::cast_precision_loss)]
    let (zone_min, zone_size) = {
        let area = window.safe_area;
        let min = Vec2::new(area.left as f32, area.top as f32);
        let max = Vec2::new(
            window.size.width.saturating_sub(area.right) as f32,
            window.size.height.saturating_sub(area.bottom) as f32,
        );
        (min / scale, ((max - min) / scale).max(Vec2::ZERO))
    };

    let scratch = &mut *scratch;
    scratch.roots.clear();
    scratch.wraps.clear();
    scratch.scrolls.clear();
    // Камера кадра (с наименьшим `order`, как у рендера): для элементов над точками мира
    #[allow(clippy::cast_precision_loss)]
    let screen = Vec2::new(window.size.width as f32, window.size.height as f32);
    let view_proj =
        cameras
            .iter()
            .min_by_key(|(camera, _)| camera.order)
            .map(|(camera, global)| {
                camera.projection(screen.x / screen.y.max(1.0)) * global.0.inverse()
            });
    for (entity, parent) in &roots {
        // Корень — элемент без родителя-элемента (родитель может быть обычной сущностью)
        if parent.is_some_and(|p| nodes.contains(p.parent())) {
            continue;
        }
        let layer = nodes.get(entity).map_or(0, |(node, ..)| node.layer);
        scratch.roots.push((layer, entity));
    }
    // При равном слое элементы над точками мира (полосы здоровья, метки) — под экранами:
    // они часть сцены, окно диалога должно их закрывать
    scratch
        .roots
        .sort_by_key(|&(layer, entity)| (layer, !anchors.contains(entity), entity.index()));

    let mut pass = Pass {
        nodes: &nodes,
        texts: &texts,
        scrolls: &scrolls,
        scale,
        order: 0,
    };
    for index in 0..scratch.roots.len() {
        let (_, root) = scratch.roots[index];
        let Ok((node, ..)) = nodes.get(root) else {
            continue;
        };
        let size = resolve(&pass, root, node, zone_size, zone_size);
        let (min, visible) = match anchors.get(root) {
            // Над точкой мира: точка элемента `anchor` — в проекции цели
            Ok(anchor) => match world_point(anchor, view_proj, &targets, screen) {
                Some(point) => (
                    point / scale - node.anchor.fraction() * size + node.offset,
                    true,
                ),
                None => (Vec2::ZERO, false),
            },
            Err(_) => (
                zone_min + node.anchor.fraction() * (zone_size - size) + node.offset,
                true,
            ),
        };
        let width_given = node.width != Val::Auto;
        arrange(
            &mut pass,
            &mut rects,
            scratch,
            root,
            (min, size, width_given),
            None,
            visible,
        );
    }
    for &(entity, offset, content) in &scratch.scrolls {
        // Точное сравнение намеренно: то же значение не пишем — список не считается изменённым
        #[allow(clippy::float_cmp)]
        if let Ok(mut scroll) = scrolls.get_mut(entity)
            && (scroll.offset != offset || scroll.content != content)
        {
            scroll.offset = offset;
            scroll.content = content;
        }
    }
    // Перенос текста по ширине элемента: вёрстка текста увидит его в следующем кадре
    for &(entity, width) in &scratch.wraps {
        if let Ok(mut text) = texts.get_mut(entity)
            && text.max_width != Some(width)
        {
            text.max_width = Some(width);
        }
    }
}

/// Где на экране (физические пиксели) точка мира над целью. `None` — цели нет, камеры нет
/// или точка за камерой.
fn world_point(
    anchor: &UiWorldAnchor,
    view_proj: Option<Mat4>,
    targets: &Query<&GlobalTransform>,
    screen: Vec2,
) -> Option<Vec2> {
    let target = targets.get(anchor.target).ok()?;
    let clip = view_proj? * (target.translation() + anchor.offset).extend(1.0);
    if clip.w <= 1e-4 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some(Vec2::new(
        f32::midpoint(ndc.x, 1.0) * screen.x,
        (1.0 - ndc.y) * 0.5 * screen.y,
    ))
}

/// Размер элемента в родителе с содержимым `available` (без «заполнить» в строке —
/// его раздаёт строка). `Auto` — по содержимому.
fn resolve(pass: &Pass, entity: Entity, node: &UiNode, available: Vec2, fill: Vec2) -> Vec2 {
    let preferred = || preferred(pass, entity);
    let axis = |val: Val, available: f32, fill: f32, auto: &dyn Fn() -> f32| match val {
        Val::Px(points) => points.max(0.0),
        Val::Percent(share) => (share * available).max(0.0),
        Val::Fill => fill.max(0.0),
        Val::Auto => auto(),
    };
    let size = Vec2::new(
        axis(node.width, available.x, fill.x, &|| preferred().x),
        axis(node.height, available.y, fill.y, &|| preferred().y),
    );
    limit(node, size)
}

/// Размер с пределами `max_width` / `max_height`.
fn limit(node: &UiNode, size: Vec2) -> Vec2 {
    Vec2::new(
        node.max_width.map_or(size.x, |max| size.x.min(max)),
        node.max_height.map_or(size.y, |max| size.y.min(max)),
    )
}

/// Размер по содержимому: дети и текст, плюс отступы. `Px` — как задан, доли — 0
/// (их знает только родитель).
fn preferred(pass: &Pass, entity: Entity) -> Vec2 {
    let Ok((node, children, text_layout, visibility)) = pass.nodes.get(entity) else {
        return Vec2::ZERO;
    };
    if visibility.is_some_and(|v| !v.0) {
        return Vec2::ZERO;
    }
    let fixed = |val: Val, content: f32| match val {
        Val::Px(points) => points.max(0.0),
        Val::Auto => content,
        Val::Percent(_) | Val::Fill => 0.0,
    };
    // Если оба размера заданы, содержимое считать незачем
    if let (Val::Px(w), Val::Px(h)) = (node.width, node.height) {
        return limit(node, Vec2::new(w.max(0.0), h.max(0.0)));
    }
    let mut content = Vec2::ZERO;
    if let Some(layout) = text_layout
        && pass
            .texts
            .get(entity)
            .is_ok_and(|text| text.mode == TextMode::Ui)
    {
        content = content.max(layout.size);
    }
    let mut count = 0u32;
    let mut flow = Vec2::ZERO;
    for child in children.into_iter().flatten() {
        let Ok((child_node, _, _, child_visibility)) = pass.nodes.get(*child) else {
            continue;
        };
        if child_visibility.is_some_and(|v| !v.0) {
            continue; // скрытый — не занимает места
        }
        let size = {
            let p = preferred(pass, *child);
            Vec2::new(fixed(child_node.width, p.x), fixed(child_node.height, p.y))
        };
        count += 1;
        match node.layout {
            Layout::Row => flow = Vec2::new(flow.x + size.x, flow.y.max(size.y)),
            Layout::Column => flow = Vec2::new(flow.x.max(size.x), flow.y + size.y),
            Layout::Overlay => flow = flow.max(size + child_node.offset.max(Vec2::ZERO)),
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let gaps = node.gap * count.saturating_sub(1) as f32;
    match node.layout {
        Layout::Row => flow.x += gaps,
        Layout::Column => flow.y += gaps,
        Layout::Overlay => {}
    }
    let content = content.max(flow) + node.padding.size();
    limit(
        node,
        Vec2::new(fixed(node.width, content.x), fixed(node.height, content.y)),
    )
}

/// Размер «заполнить» вдоль строки или столбца: место без детей с размером, без промежутков,
/// поровну между детьми с `Fill`.
fn flow_fill(pass: &Pass, children: &[(i32, u32, Entity)], node: &UiNode, content: Vec2) -> f32 {
    if node.layout == Layout::Overlay {
        return 0.0;
    }
    let row = node.layout == Layout::Row;
    let along = |v: Vec2| if row { v.x } else { v.y };
    let (mut fixed, mut fills, mut shown) = (0.0, 0u32, 0u32);
    for &(_, _, child) in children {
        let Ok((child_node, _, _, visibility)) = pass.nodes.get(child) else {
            continue;
        };
        if visibility.is_some_and(|v| !v.0) {
            continue;
        }
        shown += 1;
        let val = if row {
            child_node.width
        } else {
            child_node.height
        };
        if val == Val::Fill {
            fills += 1;
        } else {
            fixed += along(resolve(pass, child, child_node, content, Vec2::ZERO));
        }
    }
    if fills == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let gaps = node.gap * shown.saturating_sub(1) as f32;
    #[allow(clippy::cast_precision_loss)]
    let share = ((along(content) - fixed - gaps) / fills as f32).max(0.0);
    share
}

/// Дети-элементы в конец общего списка — по слою, при равном — в порядке `Children`.
/// Возвращает их место в списке.
fn collect_children(
    pass: &Pass,
    scratch: &mut LayoutScratch,
    children: Option<&Children>,
) -> (usize, usize) {
    let start = scratch.children.len();
    for (index, child) in children.into_iter().flatten().enumerate() {
        if let Ok((child_node, ..)) = pass.nodes.get(*child) {
            scratch.children.push((
                child_node.layer,
                u32::try_from(index).unwrap_or(u32::MAX),
                *child,
            ));
        }
    }
    let end = scratch.children.len();
    scratch.children[start..end].sort_unstable_by_key(|&(layer, index, _)| (layer, index));
    (start, end)
}

/// Длина содержимого строки или столбца вдоль раскладки (дети и промежутки), точки.
fn flow_length(pass: &Pass, children: &[(i32, u32, Entity)], node: &UiNode, content: Vec2) -> f32 {
    let row = node.layout == Layout::Row;
    let mut total = 0.0;
    let mut shown = 0u32;
    for &(_, _, child) in children {
        let Ok((child_node, _, _, visibility)) = pass.nodes.get(child) else {
            continue;
        };
        if visibility.is_some_and(|v| !v.0) {
            continue;
        }
        shown += 1;
        let size = resolve(pass, child, child_node, content, Vec2::ZERO);
        total += if row { size.x } else { size.y };
    }
    #[allow(clippy::cast_precision_loss)]
    let gaps = node.gap * shown.saturating_sub(1) as f32;
    total + gaps
}

/// Место ребёнка в строке или столбце (от начала содержимого) и его размер. Сдвигает `cursor`.
fn flow_place(
    pass: &Pass,
    (child, child_node, hidden): (Entity, &UiNode, bool),
    node: &UiNode,
    content: Vec2,
    fill_main: f32,
    cursor: &mut f32,
) -> (Vec2, Vec2) {
    let row = node.layout == Layout::Row;
    let fill = if row {
        Vec2::new(fill_main, content.y)
    } else {
        Vec2::new(content.x, fill_main)
    };
    let mut size = if hidden {
        Vec2::ZERO
    } else {
        resolve(pass, child, child_node, content, fill)
    };
    let (cross_val, cross_space) = if row {
        (child_node.height, content.y)
    } else {
        (child_node.width, content.x)
    };
    if node.align == Align::Stretch && cross_val == Val::Auto {
        if row {
            size.y = cross_space;
        } else {
            size.x = cross_space;
        }
    }
    let cross_size = if row { size.y } else { size.x };
    let cross = match node.align {
        Align::Start | Align::Stretch => 0.0,
        Align::Center => (cross_space - cross_size) * 0.5,
        Align::End => cross_space - cross_size,
    };
    let place = if row {
        Vec2::new(*cursor, cross)
    } else {
        Vec2::new(cross, *cursor)
    };
    if !hidden {
        *cursor += (if row { size.x } else { size.y }) + node.gap;
    }
    (place + child_node.offset, size)
}

/// Ставит элемент в `min` размером `size` (точки) и раскладывает детей.
#[allow(clippy::too_many_arguments)] // рекурсивный ход: состояние вёрстки и место элемента
/// `width_given` — ширину задали снаружи (своя `Px`, доля, «заполнить» или растяжение
/// столбцом): текст элемента переносится по ней. Ширина «по содержимому» — не переносится,
/// иначе текст не смог бы стать шире.
fn arrange(
    pass: &mut Pass,
    rects: &mut Query<&mut UiRect>,
    scratch: &mut LayoutScratch,
    entity: Entity,
    (min, size, width_given): (Vec2, Vec2, bool),
    clip: Option<[Vec2; 2]>,
    parent_visible: bool,
) {
    let Ok((node, children, _, visibility)) = pass.nodes.get(entity) else {
        return;
    };
    let visible = parent_visible && visibility.is_none_or(|v| v.0);
    let scale = pass.scale;
    let rect = UiRect {
        min: min * scale,
        size: size * scale,
        clip: clip.map(|[a, b]| [a * scale, b * scale]),
        order: pass.order,
        visible,
        padding: [
            node.padding.left * scale,
            node.padding.top * scale,
            node.padding.right * scale,
            node.padding.bottom * scale,
        ],
    };
    pass.order += 1;
    if let Ok(mut current) = rects.get_mut(entity)
        && *current != rect
    {
        *current = rect;
    }

    let content_min = min + Vec2::new(node.padding.left, node.padding.top);
    let content = (size - node.padding.size()).max(Vec2::ZERO);
    if visible
        && width_given
        && pass
            .texts
            .get(entity)
            .is_ok_and(|text| text.mode == TextMode::Ui)
    {
        scratch.wraps.push((entity, content.x));
    }
    let child_clip = if node.clip {
        let own = [min, min + size];
        Some(clip.map_or(own, |[a, b]| [a.max(own[0]), b.min(own[1])]))
    } else {
        clip
    };

    let (start, end) = collect_children(pass, scratch, children);

    let fill_main = flow_fill(pass, &scratch.children[start..end], node, content);
    // Список: столбец сдвинут на прокрутку; сдвиг — в пределах содержимого
    let mut cursor = 0.0;
    if let Ok(scroll) = pass.scrolls.get(entity) {
        let total = flow_length(pass, &scratch.children[start..end], node, content);
        let viewport = if node.layout == Layout::Row {
            content.x
        } else {
            content.y
        };
        let offset = scroll.offset.clamp(0.0, (total - viewport).max(0.0));
        cursor = -offset;
        scratch.scrolls.push((entity, offset, total));
    }
    for i in start..end {
        let child = scratch.children[i].2;
        let Ok((child_node, _, _, child_visibility)) = pass.nodes.get(child) else {
            continue;
        };
        let hidden = child_visibility.is_some_and(|v| !v.0);
        let (child_min, child_size) = if node.layout == Layout::Overlay {
            let child_size = resolve(pass, child, child_node, content, content);
            let place = content_min
                + child_node.anchor.fraction() * (content - child_size)
                + child_node.offset;
            (place, child_size)
        } else {
            let (place, child_size) = flow_place(
                pass,
                (child, child_node, hidden),
                node,
                content,
                fill_main,
                &mut cursor,
            );
            (content_min + place, child_size)
        };
        let stretched = node.layout == Layout::Column && node.align == Align::Stretch;
        let width_given = child_node.width != Val::Auto || stretched;
        arrange(
            pass,
            rects,
            scratch,
            child,
            (child_min, child_size, width_given),
            child_clip,
            visible,
        );
    }
    scratch.children.truncate(start);
}
