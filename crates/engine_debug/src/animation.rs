//! Отладка анимации (АН-18): видно, почему персонаж в этой позе.
//!
//! - F6 (`debug.skeleton`) — кости всех скелетов линиями поверх сцены.
//! - Окно «Анимация» (с интерфейсом, F4): выбор персонажа; слои — вес, режим, клип, время,
//!   переход; граф — состояния слоёв и параметры (их можно менять прямо в окне); LOD, цели IK,
//!   root motion, последние события. Ползунок `anim.time_scale` замедляет анимацию.

use std::collections::VecDeque;
use std::fmt::Write as _;

use engine_assets::formats::{AnimationClip, Skeleton};
use engine_assets::{AssetServer, Assets};
use engine_core::{CVar, Time};
use engine_ecs::prelude::*;
use engine_render::{Color, DEBUG_UI, DebugDraw, Ui, egui};
use engine_scene::{
    ANIM_TIME_SCALE, AnimEvent, AnimGraph, AnimationPlayer, Animator, GlobalTransform, Ik,
    LayerBlend, LayerTransition, ParamValue, SceneRoot, SkeletonBones,
};

pub static DEBUG_SKELETON: CVar<bool> = CVar::new(
    "debug.skeleton",
    false,
    "Кости скелетов линиями поверх сцены (F6)",
);

/// Сколько последних событий держит окно.
const EVENT_HISTORY: usize = 10;

/// Выбранный в окне персонаж и его последние события.
#[derive(Resource, Debug, Default)]
pub(crate) struct AnimationDebug {
    selected: Option<Entity>,
    events: VecDeque<(f32, String)>,
}

/// Кости — линиями от родителя к кости, поверх сцены: внутри тела их иначе не видно.
pub(crate) fn draw_skeletons(
    skeletons: Res<Assets<Skeleton>>,
    roots: Query<&SkeletonBones>,
    globals: Query<&GlobalTransform>,
    mut debug: ResMut<DebugDraw>,
) {
    if !DEBUG_SKELETON.get() {
        return;
    }
    let color = Color::rgb(1.0, 0.85, 0.2);
    for bones in &roots {
        let Some(skeleton) = skeletons.get_loaded(&bones.skeleton) else {
            continue;
        };
        for (bone, parent) in skeleton.parents().iter().enumerate() {
            let (Some(parent), Some(&entity)) = (parent, bones.entities.get(bone)) else {
                continue;
            };
            let Some(&parent) = bones.entities.get(usize::from(*parent)) else {
                continue;
            };
            if let (Ok(a), Ok(b)) = (globals.get(parent), globals.get(entity)) {
                debug.overlay_line(a.translation(), b.translation(), color);
            }
        }
    }
}

/// События выбранного персонажа — в историю окна.
pub(crate) fn collect_events(
    time: Res<Time>,
    mut events: MessageReader<AnimEvent>,
    mut state: ResMut<AnimationDebug>,
) {
    let now = time.elapsed().as_secs_f32();
    for event in events.read() {
        if Some(event.entity) == state.selected {
            state.events.push_front((now, event.name.clone()));
            state.events.truncate(EVENT_HISTORY);
        }
    }
}

type Inspected = (
    Entity,
    &'static mut AnimationPlayer,
    Option<&'static mut Animator>,
    Option<&'static Ik>,
    Option<&'static SceneRoot>,
    Option<&'static Name>,
);

/// Подпись персонажа: имя сущности, файл сцены или номер.
fn label(
    server: &AssetServer,
    entity: Entity,
    root: Option<&SceneRoot>,
    name: Option<&Name>,
) -> String {
    if let Some(name) = name.filter(|n| !n.as_str().is_empty()) {
        return name.as_str().to_owned();
    }
    root.and_then(|r| server.path(r.0.untyped_id()))
        .map_or_else(
            || format!("{entity}"),
            |path| {
                let file = path.rsplit('/').next().unwrap_or(&path).to_owned();
                format!("{file} {entity}")
            },
        )
}

/// Изменение параметра аниматора из окна.
enum Edit {
    Float(String, f32),
    Bool(String, bool),
    Trigger(String),
}

#[allow(clippy::too_many_lines)] // окно: таблицы слоёв, графа и IK одним проходом
pub(crate) fn animation_window(
    ui: Res<Ui>,
    time: Res<Time>,
    server: Res<AssetServer>,
    clips: Res<Assets<AnimationClip>>,
    graphs: Res<Assets<AnimGraph>>,
    mut state: ResMut<AnimationDebug>,
    mut players: Query<Inspected>,
) {
    if !DEBUG_UI.get() || players.is_empty() {
        return;
    }
    // Сначала модели из сцен (персонажи), потом прочие проигрыватели (свет, спрайты)
    let mut sorted: Vec<(bool, String, Entity)> = players
        .iter()
        .map(|(entity, _, _, _, root, name)| {
            (root.is_none(), label(&server, entity, root, name), entity)
        })
        .collect();
    sorted.sort();
    let labels: Vec<(Entity, String)> = sorted.into_iter().map(|(_, l, e)| (e, l)).collect();
    if state
        .selected
        .is_none_or(|e| !labels.iter().any(|(l, _)| *l == e))
    {
        state.selected = labels.first().map(|(e, _)| *e);
        state.events.clear();
    }
    let mut edits = Vec::new();
    egui::Window::new("Анимация")
        .default_pos([520.0, 12.0])
        .default_width(460.0)
        .show(ui.ctx(), |ui| {
            let mut selected = state.selected;
            let current = labels
                .iter()
                .find(|(e, _)| Some(*e) == selected)
                .map_or_else(String::new, |(_, l)| l.clone());
            egui::ComboBox::from_label("персонаж")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (entity, text) in &labels {
                        ui.selectable_value(&mut selected, Some(*entity), text);
                    }
                });
            if selected != state.selected {
                state.selected = selected;
                state.events.clear();
            }
            let mut scale = ANIM_TIME_SCALE.get();
            if ui
                .add(egui::Slider::new(&mut scale, 0.0..=2.0).text("скорость времени"))
                .changed()
            {
                ANIM_TIME_SCALE.set(scale);
            }
            let Some(Ok((_, player, animator, ik, _, _))) =
                state.selected.map(|e| players.get_mut(e))
            else {
                return;
            };
            let (interval, visible) = player.lod();
            let mut summary = format!(
                "LOD: поза каждые {interval} шаг., {}",
                if visible {
                    "видим"
                } else {
                    "вне камеры — только время"
                }
            );
            if let Some((moved, turned)) = player.root_delta() {
                let (_, angle) = turned.to_axis_angle();
                // [Rust] `write!` в строку — без промежуточной `String`
                let _ = write!(
                    summary,
                    " · root motion за шаг: {:.3} м, {:.1}°",
                    moved.length(),
                    angle.to_degrees()
                );
            }
            ui.label(summary);

            ui.separator();
            ui.strong("Слои");
            egui::Grid::new("layers")
                .striped(true)
                .num_columns(5)
                .show(ui, |ui| {
                    for header in ["#", "вес", "клип", "время", "переход"] {
                        ui.label(header);
                    }
                    ui.end_row();
                    for index in 0..player.layer_count() {
                        let Some(layer) = player.layer(index) else {
                            continue;
                        };
                        let mode = match layer.blend() {
                            LayerBlend::Override => "",
                            LayerBlend::Additive(_) => " +",
                        };
                        ui.label(format!("{index}{mode}"));
                        ui.label(format!("{:.2}", layer.weight));
                        let clip = layer
                            .current_clip()
                            .and_then(|c| clips.get_loaded(c))
                            .map_or("—", |c| c.name.as_str());
                        let space = if layer.is_space() {
                            " (blend space)"
                        } else {
                            ""
                        };
                        ui.label(format!("{clip}{space}"));
                        let duration = layer.motion_duration(&clips).unwrap_or(0.0);
                        let share = if duration > 0.0 {
                            (layer.time() / duration).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        ui.add(
                            egui::ProgressBar::new(share)
                                .desired_width(120.0)
                                .text(format!("{:.2} / {duration:.2} с", layer.time())),
                        );
                        let transition =
                            layer.transition().map_or_else(String::new, |(kind, p)| {
                                let kind = match kind {
                                    LayerTransition::Crossfade => "кроссфейд",
                                    LayerTransition::Inertialize => "инерциализация",
                                };
                                format!("{kind} {:.0}%", p * 100.0)
                            });
                        ui.label(transition);
                        ui.end_row();
                    }
                });

            if let Some(animator) = animator {
                ui.separator();
                let path = server
                    .path(animator.graph().untyped_id())
                    .unwrap_or_else(|| "граф из кода".to_owned());
                ui.strong(format!("Граф: {path}"));
                if let Some(graph) = graphs.get_loaded(animator.graph()) {
                    for layer in 0..graph.layer_count() {
                        let name = animator.state(graph, layer).unwrap_or("—");
                        ui.label(format!("слой {layer}: состояние «{name}»"));
                    }
                }
                egui::Grid::new("parameters").num_columns(2).show(ui, |ui| {
                    for (name, value) in animator.parameters() {
                        ui.label(name);
                        match value {
                            ParamValue::Float(mut v) => {
                                if ui.add(egui::DragValue::new(&mut v).speed(0.05)).changed() {
                                    edits.push(Edit::Float(name.to_owned(), v));
                                }
                            }
                            ParamValue::Bool(mut v) => {
                                if ui.checkbox(&mut v, "").changed() {
                                    edits.push(Edit::Bool(name.to_owned(), v));
                                }
                            }
                            ParamValue::Trigger(_) => {
                                if ui.button("поднять").clicked() {
                                    edits.push(Edit::Trigger(name.to_owned()));
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
                // Правки — после показа: параметры только что читались
                let mut animator = animator;
                for edit in edits.drain(..) {
                    match edit {
                        Edit::Float(name, v) => animator.set_float(&name, v),
                        Edit::Bool(name, v) => animator.set_bool(&name, v),
                        Edit::Trigger(name) => animator.trigger(&name),
                    };
                }
            }

            if let Some(ik) = ik {
                ui.separator();
                ui.strong("IK");
                egui::Grid::new("ik").num_columns(2).show(ui, |ui| {
                    for goal in ik.goals() {
                        ui.label(&goal.name);
                        ui.add(egui::ProgressBar::new(goal.weight()).desired_width(120.0));
                        ui.end_row();
                    }
                });
            }

            ui.separator();
            ui.strong("События");
            let now = time.elapsed().as_secs_f32();
            if state.events.is_empty() {
                ui.label("—");
            }
            for (at, name) in &state.events {
                ui.label(format!("{name} — {:.1} с назад", now - at));
            }
        });
}
