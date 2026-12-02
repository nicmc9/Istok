//! Сцена `fx` (ИГ-08): факел (огонь, дым, искры), снег над сценой и орк, у которого по
//! событию клипа «strike» из правой руки летят искры удара. Все эффекты — файлы
//! `assets/fx/*.particles.ron`, правка видна на лету.

use engine::assets::formats::{AnimationClip, Gltf};
use engine::prelude::*;
use engine::scene::{AnimationPlayer, EffectOnEvent};

use crate::scenes::FitTo;

/// Доли клипа орка, где он «бьёт» (в glTF событий нет — их ставит приложение).
const STRIKES: [f32; 2] = [0.27, 0.7];

pub(crate) fn spawn(commands: &mut Commands, server: &AssetServer) {
    commands.spawn((
        Particles::new(server.load("fx/torch.particles.ron")),
        Transform::from_xyz(-1.3, 0.9, -0.6),
    ));
    commands.spawn((
        Particles::new(server.load("fx/snow.particles.ron")),
        Transform::from_xyz(0.0, 5.0, 0.0),
    ));
    commands.spawn((
        SceneRoot(server.load("models/orc/orc.glb")),
        FitTo {
            height: 1.8,
            position: Vec3::new(1.6, 0.0, -0.4),
        },
        Transform::default(),
        EffectOnEvent {
            event: "strike".to_owned(),
            effect: server.load("fx/hit.particles.ron"),
            bone: "mixamorig:RightHand".to_owned(),
        },
    ));
}

/// Клипу орка — метки «strike», один раз после загрузки.
pub(crate) fn add_orc_strikes(
    server: Res<AssetServer>,
    roots: Query<&SceneRoot, (Added<AnimationPlayer>, With<EffectOnEvent>)>,
    gltfs: Res<Assets<Gltf>>,
    mut clips: ResMut<Assets<AnimationClip>>,
) {
    for root in &roots {
        let is_orc = server
            .path(root.0.untyped_id())
            .is_some_and(|path| path.ends_with("orc.glb"));
        let Some(gltf) = gltfs.get_loaded(&root.0).filter(|_| is_orc) else {
            continue;
        };
        for handle in &gltf.animations {
            let Some(clip) = clips.get_mut(handle) else {
                continue;
            };
            if clip.events.iter().any(|e| e.name == "strike") {
                continue;
            }
            let duration = clip.duration;
            for phase in STRIKES {
                clip.add_event(phase * duration, "strike");
            }
        }
    }
}
