# Анимация: как собрать персонажа

Руководство по шагам — от модели glTF до персонажа, который ходит, смотрит, ставит ноги на
ступени и звучит шагами. Как это устроено внутри — раздел «Анимация» в
[acrhitecture.md](acrhitecture.md). Все шаги собраны в сцене `character` sandbox:

```sh
cargo run -p sandbox -- --cvar sandbox.scene=character
```

Код — `apps/sandbox/src/character.rs`, граф — `assets/anim/fox_character.animgraph.ron`.
WASD или стрелки — идти (относительно камеры), Shift — бежать, L — оглядеться, F4 — окно
«Анимация», F6 — кости.

## 1. Модель

glTF (`.glb` или `.gltf`) со скелетом (skin) и клипами — в `assets/`. Поворот Z-up → Y-up
узлом над скелетом (так экспортирует Blender) движок учитывает сам.

```rust
commands.spawn((SceneRoot(server.load("models/fox.glb")), Transform::default()));
```

Из файла получаются: скелет `fox.glb#Skeleton` (кости по именам), клипы `fox.glb#Animation0`,
`#Animation1`… и меши. При загрузке клипы сжимаются — лишние ключи удаляются с ошибкой не больше
`assets.clip_error` роста скелета (0.001; `0` — без сжатия). Клип ищет кости по имени, поэтому
играет на любой модели с теми же именами (Mixamo → Mixamo).

## 2. Просто клип

Если графа не нужно — проигрыватель на корне сцены:

```rust
commands.entity(root).insert(AnimationPlayer::new(gltf.animations[0].clone()));
player.inertialize(run, 0.3); // переход без рывка, считается только новый клип
player.crossfade(run, 0.3);   // классическое смешивание двух клипов
player.layer_mut(1).play(wave).set_mask(Some(BoneMask::subtree("mixamorig:Spine")));
```

## 3. Граф

Логика «когда что играть» — в файле графа, не в коде. Правка файла видна без перезапуска.

```ron
(
    clips: {                                     // короткие имена клипов
        "idle": "../models/fox.glb#Animation0",
        "walk": "../models/fox.glb#Animation1",
        "run":  "../models/fox.glb#Animation2",
    },
    parameters: { "speed": Float(0.0), "look": Trigger },
    layers: [
        (machine: (states: [                     // слой 0 — всё тело
            (name: "idle", motion: Clip("idle"),
             transitions: [(to: "move", when: [Greater("speed", 20.0)], duration: 0.25)]),
            (name: "move", motion: Line(points: [(134.0, "walk"), (266.0, "run")], x: "speed"),
             transitions: [(to: "idle", when: [Less("speed", 10.0)], duration: 0.3)]),
        ])),
        (mask: ["b_Spine01_02"], machine: (     // слой 1 — верх тела
            states: [
                (name: "none"),                  // без движения: слой уходит в вес 0
                (name: "look", motion: Clip("idle"), looping: false,
                 transitions: [(to: "none", exit_time: 1.0, duration: 0.5)]),
            ],
            any: [(to: "look", when: [Trigger("look")], duration: 0.3)],
        )),
    ],
)
```

- **Параметры:** `Float`, `Bool`, `Trigger` (живёт один шаг логики — нажатие не «выстрелит» позже).
- **Состояние** играет `Clip`, blend space (`Line` по одному параметру, `Plane` по двум), ничего
  или вложенную машину (`Machine(...)`). `looping: false` — клип один раз.
- **Переход:** `when` — все условия сразу (`Greater`, `Less`, `Is`, `Not`, `Trigger`);
  `exit_time: 1.0` — не раньше, чем клип доиграл; `duration`; `blend: Crossfade` (по умолчанию
  инерциализация); `interruptible: false`. `any` — переходы из любого состояния машины.
- **Слой:** `mask` — корни поддеревьев костей, `blend: Additive(FirstFrame)`, `weight`.
- Ошибка в графе — в логе с местом («слой 1: look: нет параметра «loook»»). Персонаж доигрывает
  текущее движение без переходов, пока файл не исправлен; после исправления граф подхватывается
  с тем же состоянием.

Из кода то же собирается `GraphDef::default().with_parameter(..).with_layer(LayerDef::new(..))`
и `AnimGraph::new(def)`.

## 4. Animator и параметры

```rust
commands.spawn((
    SceneRoot(server.load("models/fox.glb")),
    Animator::new(server.load("anim/fox.animgraph.ron")), // проигрыватель добавится сам
));

fn control(actions: Res<Actions>, mut q: Query<(&mut Animator, &Character)>) {
    for (mut anim, character) in &mut q {
        anim.set_float("speed", character.speed);
        if actions.pressed("look") { anim.trigger("look"); }
    }
}
```

Ввод — через действия (`Actions`): одно имя у клавиши L и у экранной кнопки «Огляд» на телефоне;
`actions.axis("move")` — WASD, стрелки и экранный стик. Привязки и экранное управление лисы —
`bind_actions` и `spawn_touch_controls` в `character.rs`.

**Чтобы ноги не скользили,** точки blend space должны стоять на скоростях, с которыми лапы идут в
самих клипах, а параметр — быть настоящей скоростью персонажа в единицах скелета. Скорость клипа
меряется по опорной ноге: пока стопа на земле, она едет назад со скоростью персонажа. У лисы Walk —
134, Run — 266 единиц скелета в секунду. Медленнее самого медленного клипа (разгон) уменьшайте
`player.speed` пропорционально — так сделано в `character.rs`.

## 5. Движение

Анимация сама персонажа не двигает: клипы снимают «на месте». Персонаж — кинематическое тело
с капсулой и контроллером: игра отдаёт ему скорость из шага 4, контроллер обходит стены, шагает
на ступени, держится земли и падает. Отдельные ноги доводит IK (шаг 6).

```rust
commands.entity(hero).insert((
    // Капсула ростом 1.8 м, ноги в начале координат
    Collider::capsule(0.6, 0.3).with_offset(Vec3::Y * 0.9),
    CharacterController { step_height: 0.3, ..default() },
));

// Шаг логики: .after(AnimationSystems).before(PhysicsSystems)
controller.velocity = forward * speed;
if jump && state.grounded { controller.jump(5.0); }
// В граф — фактическая скорость (`CharacterState::velocity`): у стены лапы не бегут на месте
animator.set_float("speed", state.velocity.length());
```

Пример — `apps/sandbox/src/character.rs`. Коллайдер масштабируется вместе с `Transform`: у модели,
вписанной в рост, капсула задаётся в единицах модели. Без физики (`physics.enabled=false`)
двигайте `Transform` сами.

Если в клипах есть движение корня (root motion), оно может вести персонажа само:

```rust
player.set_root_motion(Some(RootMotion::new("mixamorig:Hips")));          // двигать Transform
player.set_root_motion(Some(RootMotion::new("mixamorig:Hips").manual())); // только посчитать
// Ручной режим — через контроллер, чтобы корень не проходил сквозь стены:
if let Some((offset, turn)) = player.root_delta() {
    controller.translate(transform.rotation * (offset * transform.scale));
    transform.rotation *= turn;
}
```

## 6. Ноги и взгляд (IK)

```rust
let ik = Ik::default()
    .with_pelvis("b_Hip_01")
    .with_goal(IkGoal::foot("left", "b_LeftLeg01_015", "b_LeftLeg02_016",
                            "b_LeftFoot01_017", "b_LeftFoot02_018")) // бедро, колено, лодыжка, касание
    .with_goal(IkGoal::look_at("look", "b_Head_05", head_forward, 1.0).with_weight(1.0));
commands.entity(character).insert(ik);
// каждый кадр: ik.set_target("look", target_position);
```

С физикой (`physics.enabled`) землю под каждой стопой ищет `engine_physics` сам. Ось взгляда
`head_forward` — направление морды в координатах кости головы. Выключить стопы в прыжке —
в состоянии графа: `(name: "jump", ..., ik: {"left": 0.0, "right": 0.0})`, вес меняется за
время перехода.

## 7. События: шаги, удары

В glTF событий нет — метки ставит игра, один раз после загрузки клипа:

```rust
clip.add_event(0.42 * clip.duration, "step");

fn footsteps(mut events: MessageReader<AnimEvent>) {
    for event in events.read().filter(|e| e.name == "step") { /* звук в точке event.entity */ }
}
```

Событие приходит ровно один раз на проход метки — и при длинном кадре, и при смешивании.

**Ждать конец действия без таймеров (пошаговая игра).** Удар — состояние графа с клипом без
зацикливания (`looping: false`). Ход не идёт дальше, пока удар не доиграл:

```rust
fn attack(mut animators: Query<&mut Animator>, mut turn: ResMut<Turn>) {
    animators.get_mut(turn.actor)?.trigger("attack");
    turn.waiting = true;
}

fn wait_attack(
    mut entered: MessageReader<StateEntered>,
    mut exited: MessageReader<StateExited>,
    mut finished: MessageReader<ClipFinished>,
    mut turn: ResMut<Turn>,
) {
    for e in entered.read().filter(|e| e.state == "attack") { /* замах начался */ }
    // Клип доиграл — один раз, даже если стоит на последнем кадре дольше
    if finished.read().any(|f| f.entity == turn.actor && f.layer == 0) {
        turn.waiting = false;
    }
    // Или по графу: вышли из «attack» (переход по exit_time или прерывание ударом в ответ)
    if exited.read().any(|e| e.entity == turn.actor && e.state == "attack") { /* … */ }
}
```

- `ClipFinished { entity, layer, clip }` — клип без зацикливания дошёл до конца (назад — до
  начала). Один раз; зацикленный клип его не шлёт.
- `StateEntered` / `StateExited { entity, layer, state }` — вход и выход состояния графа. У
  вложенной машины входит сначала внешнее состояние, потом её начальное; выходят наоборот.
  Прерванный переход — тоже выход и вход. Начальное состояние присылает `StateEntered` при
  первом шаге.
- Спросить сейчас: `animator.state(graph, layer)` — имя состояния, `animator.state_time(layer)` —
  секунд в нём, `player.layer(i)?.remaining(&clips)` — секунд до конца клипа (зацикленного — до
  конца круга).

## 8. Клипы с другого скелета

```rust
let clip = retarget(&orc_clip, (&orc_skeleton, &Humanoid::mixamo()), (&my_skeleton, &my_humanoid), 30.0)?;
```

`Humanoid::new([(HumanBone::Hips, "pelvis"), …])` — какие кости ваши таз, бёдра, кисти.
Обязательны таз, голова и оба бедра. Результат — обычный клип, его можно положить в граф.

## 9. Лицо (морфы)

Формы морфов (blend shapes) и их анимация приходят из glTF сами: веса — компонент `MorphWeights`
на узле меша, его двигает дорожка клипа или код. Считаются на compute (`render.skin_compute`).

## 10. Много персонажей

LOD включён сам: дальше `anim.lod_distance` (15 м) поза считается реже, вне камеры — только время
и события. `anim.lod_budget` — сколько поз за шаг всего.

## Если что-то не так

| Что видно | Почему и что делать |
|-----------|---------------------|
| Персонаж в позе привязки, клип не двигает | Имена костей клипа и скелета не совпали: в логе (debug) «у N дорожек нет кости». Клип с чужого скелета — шаг 8 |
| Ноги скользят | Скорость персонажа не совпадает со скоростью клипа — шаг 4 |
| Ноги висят над ступенью или в ней | Нет физики или коллайдера ступени; высота тела не идёт по земле — шаг 5 |
| Триггер «не срабатывает» | Он живёт один шаг: в текущем состоянии нет перехода по нему — смотрите окно «Анимация» |
| Граф не меняется после правки, переходов нет | Ошибка в файле — в логе с местом |
| Далёкие персонажи двигаются рывками | LOD: так и задумано; `anim.lod false` — для сравнения |

**Окно «Анимация»** (F4): слои с клипами, весами и переходами, состояния графа и параметры
(можно менять прямо там), веса IK, последние события. F6 — кости поверх модели.
`anim.time_scale 0.1` — разглядеть переход в замедлении.
