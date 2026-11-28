//! Земля под стопами для IK (АН-13): по лучу, который IK оставил у каждой стопы
//! (`IkKind::Foot::probe`), ищется пол. Решатель стоп — в `engine_scene`, ему физика не нужна:
//! землю может заполнить и игра.

use engine_ecs::prelude::*;
use engine_math::Vec3;
use engine_scene::{Ground, Ik, IkKind};

use crate::Physics;

/// После шага физики: точка и нормаль земли под каждой стопой. Своё тело персонажа луч
/// не видит. IK возьмёт землю на следующем шаге логики.
pub(crate) fn ground_feet(physics: Res<Physics>, mut characters: Query<(Entity, &mut Ik)>) {
    for (entity, mut ik) in &mut characters {
        for goal in ik.goals_mut() {
            if let IkKind::Foot {
                probe: Some(probe),
                ground,
                ..
            } = &mut goal.kind
            {
                *ground = physics
                    .raycast_excluding(probe.origin, -Vec3::Y, probe.length, entity)
                    .map(|hit| Ground {
                        point: hit.point,
                        normal: hit.normal,
                    });
            }
        }
    }
}
