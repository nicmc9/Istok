//! Частицы на CPU (ИГ-08, решение по L-02): шаг 10 000 живых частиц — тяжесть, сопротивление,
//! рождение на смену умершим и кривые цвета и размера на каждую частицу (как при сборке кадра).

use criterion::{Criterion, criterion_group, criterion_main};
use engine_math::Mat4;
use engine_scene::{EmitShape, EmitterDef, ParticleCloud, ParticleEffect, Range};
use std::hint::black_box;

fn effect() -> ParticleEffect {
    ParticleEffect {
        emitters: vec![EmitterDef {
            shape: EmitShape::Box {
                size: [20.0, 1.0, 20.0],
            },
            rate: 5000.0,
            lifetime: Range::new(1.5, 2.5),
            speed: Range::new(0.5, 1.5),
            gravity: 1.0,
            drag: 0.5,
            color: vec![(0.0, [1.0, 0.8, 0.5, 1.0]), (1.0, [0.5, 0.5, 0.5, 1.0])],
            size_curve: vec![(0.0, 0.5), (1.0, 2.0)],
            max: 10_000,
            ..EmitterDef::default()
        }],
    }
}

fn particles(c: &mut Criterion) {
    let effect = effect();
    let mut cloud = ParticleCloud::default();
    // Разогрев: поток рождения и смерти устоялся
    for _ in 0..240 {
        cloud.step(&effect, &Mat4::IDENTITY, true, 1.0 / 60.0);
    }
    assert!(cloud.count() >= 9_000, "живых {}", cloud.count());
    c.bench_function("частицы 10k: шаг", |b| {
        b.iter(|| cloud.step(black_box(&effect), &Mat4::IDENTITY, true, 1.0 / 60.0));
    });
    let def = &effect.emitters[0];
    c.bench_function(
        "частицы 10k: кривые цвета и размера",
        |b| {
            b.iter(|| {
                let mut sum = 0.0;
                for p in cloud.emitters()[0].live() {
                    let t = p.age / p.lifetime;
                    sum += def.color_at(t)[0] + def.size_at(t) * p.size;
                }
                black_box(sum)
            });
        },
    );
}

criterion_group!(benches, particles);
criterion_main!(benches);
