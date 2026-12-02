//! Сцена `overlays` (ИГ-06): 32×32 клетки с бегущей волной подсветки (правка на месте каждый
//! кадр), шестиугольники вокруг холма, путь через холм с пульсацией, область многоугольником.
//! Холм — полусфера: фигуры ложатся на рельеф. Орки стоят на клетках — ноги не красятся.

use engine::assets::formats::Mesh;
use engine::prelude::*;
use engine::scene::{OverlayShape, OverlayStyle, SurfaceOverlay};

const GRID: usize = 32;
const STEP: f32 = 0.9;
const CELL: f32 = 0.82;

/// Сущность с клетками: их подсветку двигает [`animate`].
#[derive(Component)]
pub(crate) struct WaveCells;

pub(crate) fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    demo: &crate::physics::PhysicsDemo,
) {
    // Холм: полусфера, наполовину в земле
    commands.spawn((
        Mesh3d {
            mesh: meshes.add(Mesh::sphere(3.0, 32, 16)),
            materials: vec![Some(demo.floor_material.clone())],
        },
        Transform::from_xyz(7.0, -1.2, 6.0),
    ));

    let mut cells = SurfaceOverlay {
        thickness: 2.0,
        ..SurfaceOverlay::default()
    };
    #[allow(clippy::cast_precision_loss)]
    let origin = -(GRID as f32 - 1.0) * STEP * 0.5;
    for row in 0..GRID {
        for column in 0..GRID {
            #[allow(clippy::cast_precision_loss)]
            let center = Vec2::new(origin + column as f32 * STEP, origin + row as f32 * STEP);
            cells.shapes.push(OverlayShape::cell(
                center,
                CELL,
                OverlayStyle::fill([0.2, 0.55, 1.0, 0.0]).with_border([0.6, 0.85, 1.0, 0.0], 0.05),
            ));
        }
    }
    commands.spawn((cells, Transform::default(), WaveCells));

    let mut marks = SurfaceOverlay {
        thickness: 4.0,
        ..SurfaceOverlay::default()
    };
    // Шестиугольники кольцом вокруг холма — на его склоне
    for i in 0..24 {
        #[allow(clippy::cast_precision_loss)]
        let angle = i as f32 / 24.0 * std::f32::consts::TAU;
        let center = Vec2::new(7.0, 6.0) + Vec2::from_angle(angle) * 2.2;
        marks.shapes.push(OverlayShape::hex(
            center,
            0.7,
            OverlayStyle::fill([1.0, 0.35, 0.2, 0.45]).with_border([1.0, 0.8, 0.5, 0.9], 0.06),
        ));
    }
    // Путь от орка через холм, с пульсацией
    marks.shapes.push(OverlayShape::path(
        vec![
            Vec2::new(-2.7, 0.9),
            Vec2::new(1.0, 2.5),
            Vec2::new(4.5, 6.0),
            Vec2::new(9.5, 6.5),
            Vec2::new(11.0, 10.0),
        ],
        0.35,
        OverlayStyle::fill([1.0, 0.85, 0.2, 0.75])
            .with_border([1.0, 1.0, 0.8, 1.0], 0.05)
            .with_pulse(1.2),
    ));
    // Область — вогнутый многоугольник
    marks.shapes.push(OverlayShape::polygon(
        vec![
            Vec2::new(-11.0, -11.0),
            Vec2::new(-4.0, -11.0),
            Vec2::new(-4.0, -8.0),
            Vec2::new(-8.0, -8.0),
            Vec2::new(-8.0, -4.0),
            Vec2::new(-11.0, -4.0),
        ],
        OverlayStyle::fill([0.4, 1.0, 0.4, 0.3]).with_border([0.6, 1.0, 0.6, 0.95], 0.12),
    ));
    commands.spawn((marks, Transform::default()));
}

/// Волна подсветки идёт по диагонали: меняются только цвета, массив тот же.
pub(crate) fn animate(time: Res<Time>, mut cells: Query<&mut SurfaceOverlay, With<WaveCells>>) {
    let t = time.elapsed().as_secs_f32();
    for mut overlay in &mut cells {
        for (index, shape) in overlay.shapes.iter_mut().enumerate() {
            let OverlayShape::Cell { style, .. } = shape else {
                continue;
            };
            let (row, column) = (index / GRID, index % GRID);
            #[allow(clippy::cast_precision_loss)]
            let phase = (row + column) as f32 * 0.25 - t * 3.0;
            let lit = phase.sin().max(0.0).powi(4);
            style.fill[3] = 0.08 + 0.45 * lit;
            style.border[3] = 0.25 + 0.6 * lit;
        }
    }
}
