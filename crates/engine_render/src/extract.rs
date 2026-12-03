//! Системы главного потока: из ECS — в команды и снимок кадра для рендера.

use std::collections::HashMap;

use engine_assets::formats::{Image, Material, Mesh};
use engine_assets::{AssetEvent, Assets};
use engine_core::{FixedTime, Time};
use engine_ecs::prelude::*;
use engine_math::Mat4;
use engine_platform::Instant;
use engine_scene::{
    AmbientLight, Camera, DirectionalLight, GlobalTransform, Mesh3d, MorphWeights, PointLight,
    SkinnedMesh, SpotLight, TransformTreeChanged, Visibility, is_visible,
};
use std::sync::Arc;

use crate::ClearColor;
use crate::command::{MaterialData, RenderCommand};
use crate::frontend::RenderFrontend;
use crate::snapshot::{CameraSnapshot, DrawItem, SkinMatrices};

/// Загруженные и выгруженные ресурсы → команды рендеру.
pub(crate) fn sync_assets(
    frontend: NonSend<RenderFrontend>,
    meshes: Res<Assets<Mesh>>,
    images: Res<Assets<Image>>,
    materials: Res<Assets<Material>>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    mut image_events: MessageReader<AssetEvent<Image>>,
    mut material_events: MessageReader<AssetEvent<Material>>,
) {
    let _zone = tracing::trace_span!("sync_assets").entered();
    let send = |command| {
        frontend.send(command);
    };
    for event in image_events.read() {
        match event {
            AssetEvent::Loaded(id) => {
                if let Some(image) = images
                    .get_by_id(*id)
                    .filter(engine_assets::Resolved::is_ready)
                {
                    send(RenderCommand::UploadImage(
                        *id,
                        Box::new(image.asset.clone()),
                    ));
                }
            }
            AssetEvent::Unloaded(id) => send(RenderCommand::RemoveImage(*id)),
            AssetEvent::Failed(..) => {}
        }
    }
    for event in mesh_events.read() {
        match event {
            AssetEvent::Loaded(id) => {
                if let Some(mesh) = meshes
                    .get_by_id(*id)
                    .filter(engine_assets::Resolved::is_ready)
                {
                    send(RenderCommand::UploadMesh(*id, Box::new(mesh.asset.clone())));
                }
            }
            AssetEvent::Unloaded(id) => send(RenderCommand::RemoveMesh(*id)),
            AssetEvent::Failed(..) => {}
        }
    }
    for event in material_events.read() {
        match event {
            AssetEvent::Loaded(id) => {
                if let Some(material) = materials
                    .get_by_id(*id)
                    .filter(engine_assets::Resolved::is_ready)
                {
                    send(RenderCommand::UploadMaterial(
                        *id,
                        MaterialData::from(material.asset),
                    ));
                }
            }
            AssetEvent::Unloaded(id) => send(RenderCommand::RemoveMaterial(*id)),
            AssetEvent::Failed(..) => {}
        }
    }
}

/// Все загруженные меши, текстуры и материалы — рендеру заново (после потери устройства).
pub(crate) fn resend_assets(
    frontend: &RenderFrontend,
    meshes: &Assets<Mesh>,
    images: &Assets<Image>,
    materials: &Assets<Material>,
) {
    let mut count = 0usize;
    for (id, image) in images.iter_loaded() {
        frontend.send(RenderCommand::UploadImage(id, Box::new(image.clone())));
        count += 1;
    }
    for (id, mesh) in meshes.iter_loaded() {
        frontend.send(RenderCommand::UploadMesh(id, Box::new(mesh.clone())));
        count += 1;
    }
    for (id, material) in materials.iter_loaded() {
        frontend.send(RenderCommand::UploadMaterial(
            id,
            MaterialData::from(material),
        ));
        count += 1;
    }
    tracing::info!("Рендеру заново отправлено ресурсов: {count}");
}

/// Максимум костей на скелет — размер массива в шейдере.
pub(crate) const MAX_JOINTS: usize = 256;

/// Значения одного меша на двух последних шагах логики: матрицы костей или веса морфов.
#[derive(Debug)]
struct History<T> {
    prev: Vec<T>,
    curr: Vec<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            prev: Vec::new(),
            curr: Vec::new(),
        }
    }
}

impl<T: Clone> History<T> {
    /// Новые матрицы текущего шага. Если с прошлого раза был шаг логики, текущие
    /// становятся предыдущими. У нового меша предыдущие = текущим: без рывка в первом кадре.
    /// Буферы меняются местами, а не копируются — выделений в установившемся режиме нет.
    fn advance(&mut self, stepped: bool, values: impl Iterator<Item = T>) {
        if stepped {
            std::mem::swap(&mut self.prev, &mut self.curr);
        }
        self.curr.clear();
        self.curr.extend(values);
        if self.prev.len() != self.curr.len() {
            self.prev.clone_from(&self.curr);
        }
    }
}

/// Матрицы костей скелета на двух последних шагах — как [`History`], но через `Arc`:
/// снимок кадра держит ссылку, а не копию (Б-21, см. `SkinMatrices`).
#[derive(Debug, Default)]
struct JointHistory {
    prev: Arc<Vec<Mat4>>,
    curr: Arc<Vec<Mat4>>,
    /// `prev` — те же матрицы, что `curr`: скелет не двигался целый шаг.
    settled: bool,
}

impl JointHistory {
    /// Новые матрицы. Если рендер ещё держит текущие, `make_mut` их копирует — иначе
    /// буфер переиспользуется.
    fn advance(&mut self, stepped: bool, values: impl Iterator<Item = Mat4>) {
        if stepped {
            std::mem::swap(&mut self.prev, &mut self.curr);
        }
        let curr = Arc::make_mut(&mut self.curr);
        curr.clear();
        curr.extend(values);
        if self.prev.len() != self.curr.len() {
            self.prev = Arc::clone(&self.curr);
        }
        self.settled = false;
    }

    /// Матрицы не менялись: не пересчитываются. После шага предыдущие догоняют текущие —
    /// одна ссылка, дальше скелет стоит без копирования и без смешивания.
    fn hold(&mut self, stepped: bool) {
        if stepped && !self.settled {
            self.prev = Arc::clone(&self.curr);
            self.settled = true;
        }
    }

    fn snapshot(&self) -> SkinMatrices {
        SkinMatrices {
            curr: Arc::clone(&self.curr),
            prev: (!self.settled).then(|| Arc::clone(&self.prev)),
        }
    }
}

/// Матрицы костей: мировая матрица кости × обратная матрица привязки — в снимок,
/// текущий и предыдущий шаг. `moved == false` — в иерархии скелета ничего не двигалось:
/// прежние матрицы верны, пересчёта нет (Б-21; дальние персонажи, которых LOD не обновил).
fn push_joints(
    snapshot: &mut crate::snapshot::FrameSnapshot,
    history: &mut JointHistory,
    stepped: bool,
    moved: bool,
    skin: &SkinnedMesh,
    globals: &Query<&GlobalTransform>,
) -> u32 {
    let joints = skin.joints.len().min(MAX_JOINTS);
    if moved || history.curr.len() != joints {
        let matrices = skin
            .joints
            .iter()
            .zip(&skin.inverse_bind_matrices)
            .take(MAX_JOINTS)
            .map(|(entity, inverse_bind)| {
                globals.get(*entity).map_or(Mat4::IDENTITY, |g| g.0) * *inverse_bind
            });
        history.advance(stepped, matrices);
    } else {
        history.hold(stepped);
    }
    push_history(snapshot, history)
}

/// Двигалось ли что-то в иерархии сущности с прошлого кадра: метка распространения
/// трансформов или мировая матрица у её корня.
fn hierarchy_moved(
    entity: Entity,
    visibility: &Query<(&Visibility, Option<&ChildOf>)>,
    roots: &Query<(Ref<TransformTreeChanged>, Ref<GlobalTransform>)>,
) -> bool {
    let mut top = entity;
    while let Ok((_, Some(parent))) = visibility.get(top) {
        top = parent.parent();
    }
    roots.get(top).map_or(true, |(tree, global)| {
        tree.is_changed() || global.is_changed()
    })
}

/// Матрицы истории — в снимок (ссылкой). Возвращает номер в `FrameSnapshot::skins`.
fn push_history(snapshot: &mut crate::snapshot::FrameSnapshot, history: &JointHistory) -> u32 {
    let index = u32::try_from(snapshot.skins.len()).unwrap_or(u32::MAX);
    snapshot.skins.push(history.snapshot());
    index
}

/// Веса морфов меша — в снимок, текущий и предыдущий шаг (АН-15).
fn push_morphs(
    snapshot: &mut crate::snapshot::FrameSnapshot,
    history: &mut History<f32>,
    stepped: bool,
    weights: &[f32],
) -> (u32, u32) {
    history.advance(stepped, weights.iter().copied());
    let start = u32::try_from(snapshot.morphs.len()).unwrap_or(u32::MAX);
    snapshot.morphs.extend_from_slice(&history.curr);
    snapshot.prev_morphs.extend_from_slice(&history.prev);
    let count = u32::try_from(history.curr.len()).unwrap_or(u32::MAX);
    (start, count)
}

/// Трансформ объекта на двух последних шагах логики — для интерполяции.
#[derive(Default)]
pub(crate) struct InterpolationState {
    steps: u64,
    transforms: HashMap<Entity, (Mat4, Mat4)>,
    /// Матрицы костей скелетных мешей на двух шагах.
    skins: HashMap<Entity, JointHistory>,
    /// Веса морфов мешей на двух шагах.
    morphs: HashMap<Entity, History<f32>>,
    /// `None` до первого кадра: тогда «предыдущий» цвет = текущему, иначе фон первых
    /// кадров смешивался бы с нулевым (прозрачным чёрным) цветом.
    clear_color: Option<(crate::Color, crate::Color)>,
}

impl InterpolationState {
    /// Сдвигает «текущее → предыдущее», если с прошлого раза был шаг логики.
    fn update(&mut self, entity: Entity, current: Mat4, stepped: bool) -> (Mat4, Mat4) {
        let entry = self.transforms.entry(entity).or_insert((current, current));
        if stepped {
            entry.0 = entry.1;
        }
        entry.1 = current;
        *entry
    }
}

/// Объект кадра: меш, трансформ, скелет и веса морфов, если есть.
type DrawnObject = (
    Entity,
    &'static Mesh3d,
    &'static GlobalTransform,
    Option<&'static SkinnedMesh>,
    Option<&'static MorphWeights>,
);

/// Заполняет снимок кадра и публикует его рендеру.
#[allow(clippy::too_many_arguments)] // система ECS: параметры — это запрашиваемые данные
pub(crate) fn extract_frame(
    clear_color: Res<ClearColor>,
    // Параметров системы — не больше 16: часы одним кортежем
    (time, fixed): (Res<Time>, Res<FixedTime>),
    ambient: Res<AmbientLight>,
    meshes: Res<Assets<Mesh>>,
    cameras: Query<(Entity, &Camera, &GlobalTransform)>,
    suns: Query<(&DirectionalLight, &GlobalTransform)>,
    points: Query<(&PointLight, &GlobalTransform)>,
    spots: Query<(&SpotLight, &GlobalTransform)>,
    objects: Query<DrawnObject>,
    globals: Query<&GlobalTransform>,
    trees: Query<(Ref<TransformTreeChanged>, Ref<GlobalTransform>)>,
    visibility: Query<(&Visibility, Option<&ChildOf>)>,
    // Контур (ИГ-03): компонент и масштаб окна для перевода точек в пиксели
    (outlines, window): (crate::style::OutlineTree, Res<engine_core::Window>),
    mut frontend: NonSendMut<RenderFrontend>,
    mut debug: ResMut<crate::DebugDraw>,
    // [Rust] `Local` — состояние, принадлежащее этой системе (как static-переменная внутри
    // функции, но своя у каждого экземпляра системы)
    mut state: Local<InterpolationState>,
) {
    let _zone = tracing::trace_span!("extract_frame").entered();
    let stepped = fixed.steps_total() != state.steps;
    state.steps = fixed.steps_total();
    let (prev_clear, curr_clear) = match state.clear_color {
        None => (clear_color.0, clear_color.0),
        Some((_, curr)) if stepped => (curr, clear_color.0),
        Some(colors) => colors,
    };
    state.clear_color = Some((prev_clear, curr_clear));

    let snapshot = frontend.snapshots.write();
    snapshot.frame = time.frame();
    snapshot.prev_clear_color = prev_clear;
    snapshot.clear_color = curr_clear;
    snapshot.step = fixed.step();
    snapshot.overstep = fixed.overstep_fraction();
    snapshot.published_at = Some(Instant::now());
    snapshot.post = crate::post::PostSettings::from_cvars();
    snapshot.shadows = crate::shadows::ShadowSettings::from_cvars();

    // Камера с наименьшим order
    snapshot.camera = cameras
        .iter()
        .min_by_key(|(_, camera, _)| camera.order)
        .map(|(entity, camera, global)| {
            let (prev, curr) = state.update(entity, global.0, stepped);
            CameraSnapshot {
                prev,
                curr,
                fov: camera.fov,
                fit: camera.fit,
                projection: camera.projection,
                near: camera.near,
                far: camera.far,
            }
        });

    extract_lights(&mut snapshot.lights, &ambient, &suns, &points, &spots);

    snapshot.draws.clear();
    snapshot.skins.clear();
    snapshot.morphs.clear();
    snapshot.prev_morphs.clear();
    for (entity, mesh3d, global, skinned, weights) in &objects {
        if !is_visible(entity, &visibility) {
            continue;
        }
        let Some(mesh) = meshes.get_loaded(&mesh3d.mesh) else {
            continue;
        };
        let (prev, curr) = state.update(entity, global.0, stepped);
        // Морфы считает compute-скиннинг: меш без скелета идёт как скелет из одной кости —
        // своей мировой матрицы, — поэтому интерполяция и тени у него те же
        let weights = weights.filter(|_| mesh.morph_count() > 0);
        let skin = match skinned.filter(|_| mesh.primitives.iter().any(|p| !p.joints.is_empty())) {
            Some(skin) => {
                let history = state.skins.entry(entity).or_default();
                let moved = hierarchy_moved(entity, &visibility, &trees);
                Some(push_joints(
                    snapshot, history, stepped, moved, skin, &globals,
                ))
            }
            None if weights.is_some() => {
                let history = state.skins.entry(entity).or_default();
                history.advance(stepped, std::iter::once(global.0));
                Some(push_history(snapshot, history))
            }
            None => None,
        };
        let morph = weights.map(|w| {
            let history = state.morphs.entry(entity).or_default();
            push_morphs(snapshot, history, stepped, &w.0)
        });
        let (outline, highlight) =
            crate::style::find_decor(entity, &outlines, crate::style::pixels_per_point(&window));
        for (index, primitive) in mesh.primitives.iter().enumerate() {
            snapshot.draws.push(DrawItem {
                mesh: mesh3d.mesh.id(),
                primitive: u32::try_from(index).unwrap_or(u32::MAX),
                material: mesh3d
                    .materials
                    .get(index)
                    .and_then(|m| m.as_ref().map(engine_assets::Handle::id)),
                prev,
                curr,
                skin,
                morph: morph.filter(|_| !primitive.morph_targets.is_empty()),
                outline,
                highlight,
            });
        }
    }
    // Линии живут один кадр: переносим в снимок и очищаем
    snapshot.lines.clear();
    snapshot.lines.append(&mut debug.vertices);
    snapshot.overlay_lines = u32::try_from(debug.overlay.len()).unwrap_or(0);
    snapshot.lines.append(&mut debug.overlay);
    frontend.snapshots.publish();

    // Удалённые сущности не должны копиться в состоянии интерполяции
    if time.frame().is_multiple_of(600) {
        state
            .transforms
            .retain(|entity, _| objects.contains(*entity) || cameras.contains(*entity));
        state.skins.retain(|entity, _| objects.contains(*entity));
        state.morphs.retain(|entity, _| objects.contains(*entity));
    }
}

/// Свет кадра: рассеянный, солнце (первое найденное), точечные и прожекторы.
fn extract_lights(
    lights: &mut crate::snapshot::LightsSnapshot,
    ambient: &AmbientLight,
    suns: &Query<(&DirectionalLight, &GlobalTransform)>,
    points: &Query<(&PointLight, &GlobalTransform)>,
    spots: &Query<(&SpotLight, &GlobalTransform)>,
) {
    lights.ambient = ambient.color.map(|c| c * ambient.intensity);
    lights.sun = suns
        .iter()
        .next()
        .map(|(sun, global)| crate::snapshot::SunSnapshot {
            direction: global.forward(),
            color: sun.color.map(|c| c * sun.intensity),
            shadows: sun.shadows,
        });
    lights.local.clear();
    lights.local.extend(
        points
            .iter()
            .map(|(light, global)| crate::lights::LocalLight {
                position: global.translation(),
                range: light.range,
                color: light.color.map(|c| c * light.intensity),
                spot: None,
                shadows: light.shadows,
            }),
    );
    lights.local.extend(
        spots
            .iter()
            .map(|(light, global)| crate::lights::LocalLight {
                position: global.translation(),
                range: light.range,
                color: light.color.map(|c| c * light.intensity),
                spot: Some(crate::lights::Spot {
                    direction: global.forward(),
                    // Внутренний угол не больше внешнего, иначе край конуса «вывернется»
                    inner: light.inner_angle.min(light.outer_angle),
                    outer: light.outer_angle,
                }),
                shadows: light.shadows,
            }),
    );
}

#[cfg(test)]
mod tests {
    use super::JointHistory;
    use engine_math::{Mat4, Vec3};

    fn at(x: f32) -> Mat4 {
        Mat4::from_translation(Vec3::X * x)
    }

    #[test]
    fn joint_history_lags_one_step() {
        let mut history = JointHistory::default();
        history.advance(false, [at(1.0)].into_iter());
        assert_eq!(*history.prev, [at(1.0)], "новый меш — без рывка");
        history.advance(true, [at(2.0)].into_iter());
        assert_eq!((history.prev[0], history.curr[0]), (at(1.0), at(2.0)));
        // Кадр без шага логики: предыдущие не сдвигаются
        history.advance(false, [at(2.0)].into_iter());
        assert_eq!((history.prev[0], history.curr[0]), (at(1.0), at(2.0)));
    }

    #[test]
    fn still_skeleton_settles_and_is_not_blended() {
        let mut history = JointHistory::default();
        history.advance(true, [at(1.0)].into_iter());
        history.advance(true, [at(2.0)].into_iter());
        assert!(history.snapshot().prev.is_some(), "двигался — смешивается");
        // Скелет замер: до шага предыдущие ещё старые
        history.hold(false);
        assert_eq!(history.snapshot().prev.as_deref(), Some(&vec![at(1.0)]));
        // После шага предыдущие = текущим, смешивать нечего
        history.hold(true);
        let snapshot = history.snapshot();
        assert!(snapshot.prev.is_none());
        assert_eq!(*snapshot.curr, [at(2.0)]);
        // Снова двинулся — смешивается от последней позы
        history.advance(true, [at(3.0)].into_iter());
        let snapshot = history.snapshot();
        assert_eq!(snapshot.prev.as_deref(), Some(&vec![at(2.0)]));
        assert_eq!(*snapshot.curr, [at(3.0)]);
    }

    #[test]
    fn snapshot_held_by_render_is_not_overwritten() {
        let mut history = JointHistory::default();
        history.advance(true, [at(1.0)].into_iter());
        // Рендер держит снимок, логика пишет следующие матрицы
        let held = history.snapshot();
        history.advance(false, [at(5.0)].into_iter());
        assert_eq!(*held.curr, [at(1.0)], "у рендера — прежние");
        assert_eq!(*history.curr, [at(5.0)]);
        // Никто не держит — буфер переиспользуется без копии
        drop(held);
        let before = std::sync::Arc::as_ptr(&history.curr);
        history.advance(false, [at(6.0)].into_iter());
        assert_eq!(std::sync::Arc::as_ptr(&history.curr), before);
    }

    #[test]
    fn joints_blend_between_steps() {
        let blend = crate::snapshot::interpolate_joint;
        assert_eq!(blend(&at(0.0), &at(4.0), 0.25), at(1.0));
        assert_eq!(blend(&at(0.0), &at(4.0), 1.0), at(4.0));
        assert_eq!(blend(&at(0.0), &at(4.0), 0.0), at(0.0));
    }
}
