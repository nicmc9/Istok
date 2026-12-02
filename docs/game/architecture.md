# Архитектура игры: слои и набросок фреймворка

> **Ориентиры и идеи, не план.** Игра «Сага» — ориентир для движка Istok, а не его заказчик.
> Движок универсальный и развивается по своему плану (`docs/task.md`). Набросок фреймворка ниже —
> черновик жанра: его пишем в паре (человек ведёт, агент помогает), а не генерируем.
> Копия в репозитории: `docs/game/architecture.md` — она основная.

Решение от 2026-11-15, уточнено 2026-12-02. Нижний слой — движок Istok на Rust (раньше в
заметках — mapsdk). Игра тоже на Rust. Этот файл больше не план писать движок на C++.

```
┌─────────────────────────────────────────────────────────┐
│  GAME — герои, главы, баланс, потом Steam               │
│  Данные. Почти без нового кода                          │
├─────────────────────────────────────────────────────────┤
│  GAME FRAMEWORK — отдельный крейт                       │
│  Ход, юниты, диалоги, квесты, экраны, камера режимов    │
│  Форма поля (сетка или нет) ещё не выбрана              │
├─────────────────────────────────────────────────────────┤
│  ENGINE — Istok                                         │
│  Рендер, окно, ввод, ресурсы, сцена, анимация,          │
│  звук и физика по желанию, ECS, CVar                    │
└─────────────────────────────────────────────────────────┘
```

Движок не знает про ход и сюжет. Фреймворк зависит от `engine` и не лежит в его крейтах.
Что добавлять в движок, а что писать здесь — в `РазработкаМоейИгры.md`, раздел «Куда класть код».
В остальных документах движка игры нет: заметки лежат в `docs/game/`.

Набросок фреймворка ниже остаётся в силе как жанровый черновик, с двумя оговорками.
Сетка, караван и процедурные карты — кандидаты, не обязательство. Шина колбэков
`GameEventBus` в Rust не переносится: вместо неё сообщения на кадр и один интерпретатор
эффектов из данных. Классы движка на C++ (Renderer, SDL, Jolt, ozz) — архив, их не пишем.

## Архив: классы слоя ENGINE на C++

Ниже — старый набросок движка, который заменён Istok. В код не переносим.
Сэмплы 01–10 из конца файла тоже закрыты движком: заново треугольник не пишем.

### Ядро (Core)

```
Engine
├── init() / shutdown() / run()
├── владеет всеми подсистемами
└── главный цикл: pollEvents → fixedUpdate → update → render

Clock
├── delta_time, fixed_delta_time
├── total_time, frame_count
└── fixed timestep accumulator (для физики)

EventBus (простой, без виртуальных вызовов)
├── subscribe<EventType>(callback)
├── publish(event)
└── Типы: WindowResize, KeyPress, MouseClick, GameEvent
```

**Почему нужен Engine, а не просто main():** когда у тебя 8 подсистем, порядок их инициализации и обновления важен. Engine гарантирует: сначала input, потом физика, потом логика, потом рендер. Без этого — баги на ровном месте.

### Окно и ввод (Platform)

```
Window (обёртка над SDL3)
├── create(width, height, title)
├── pollEvents() → заполняет InputState
├── getSize(), isFullscreen(), setFullscreen()
└── getNativeHandle() → для wgpu surface

InputState (stateless polling + events)
├── isKeyDown(key), isKeyPressed(key), isKeyReleased(key)
├── getMousePosition(), getMouseDelta()
├── isMouseButtonDown(button)
├── getGamepadAxis(axis), isGamepadButtonDown(button)
└── Разделение: pressed = в этом кадре, down = удерживается
```

**Зачем обёртка над SDL3:** чтобы игра не знала про SDL_Event. Завтра заменишь SDL на GLFW — игровой код не изменится. Плюс InputState даёт удобный API: `isKeyPressed` vs сырые SDL events.

### Рендеринг (Graphics)

```
Renderer
├── init(window) → создаёт wgpu instance, device, surface
├── beginFrame() / endFrame() / present()
├── drawMesh(mesh, transform, material)
├── drawSprite(texture, rect, transform)  // для UI и эффектов
├── setCamera(camera)
└── Внутри: собирает draw calls, сортирует, батчит

GpuDevice (тонкая обёртка над wgpu device)
├── createBuffer(desc) → Buffer
├── createTexture(desc) → Texture
├── createShaderModule(code) → ShaderModule
├── createRenderPipeline(desc) → RenderPipeline
└── createBindGroup(desc) → BindGroup

Mesh
├── vertex_buffer, index_buffer
├── submeshes[] (offset, count, material_index)
└── bounding_box (для frustum culling)

Material
├── shader (pipeline reference)
├── textures[] (albedo, normal, etc.)
├── uniforms (цвет, roughness, metallic)
└── blend_mode (opaque, transparent, additive)

Texture
├── gpu_texture (wgpu handle)
├── width, height, format
└── sampler

Camera
├── position, rotation (или view matrix)
├── projection (perspective / ortho)
├── viewport
└── worldToScreen(point), screenToRay(pixel)

ShaderManager
├── load(path) → ShaderModule
├── Компилирует WGSL шейдеры
└── Hot-reload в дебаге (следит за файлами)
```

**Ключевое решение — Renderer скрывает wgpu.**
Игра говорит: "нарисуй этот меш с этим материалом". Renderer сам разбирается с render passes, bind groups, pipeline state. Это ~80% работы движкового слоя.

### Ресурсы (Assets)

```
AssetManager
├── load<T>(path) → Handle<T>
├── get<T>(handle) → T&
├── isLoaded(handle) → bool
├── unloadUnused()
└── Внутри: кэш, reference counting, асинхронная загрузка (позже)

Handle<T> (лёгкий идентификатор, не указатель)
├── index + generation (для переиспользования слотов)
└── Безопасность: generation не совпал → ассет был удалён

Конкретные загрузчики (отдельные .cpp файлы):
├── MeshLoader    — glTF через cgltf → Mesh
├── TextureLoader — png/jpg через stb_image → Texture
├── AudioLoader   — wav/ogg → AudioBuffer
├── ShaderLoader  — wgsl файлы → ShaderModule
└── AnimLoader    — ozz файлы → AnimationClip
```

**Зачем Handle вместо указателя:** когда ассет выгружен, указатель невалиден, а Handle с generation это обнаружит. Это стандартная практика в игровых движках (ECS тоже использует такие хэндлы).

### Физика (Physics)

```
PhysicsWorld (обёртка над Jolt)
├── init(gravity)
├── step(delta_time)
├── addBody(shape, transform, type) → BodyHandle
├── removeBody(handle)
├── raycast(origin, direction) → HitResult
├── setTransform(handle, transform)
└── getTransform(handle) → Transform

Shapes: Box, Sphere, Capsule, Mesh (для статики)
BodyType: Static, Dynamic, Kinematic
```

**Для тактической RPG тебе нужны:** статические коллайдеры для уровня, raycast для клика мышью по клетке/юниту, может быть kinematic тела для юнитов. Динамическая физика скорее всего не нужна.

### Анимация (Animation)

```
AnimationSystem
├── createInstance(skeleton) → AnimHandle
├── play(handle, clip, blend_time)
├── blend(handle, clip_a, clip_b, factor)
├── update(delta_time) → обновляет все инстансы
├── getSkinMatrices(handle) → mat4[]  // для шейдера
└── Внутри: ozz-animation (или своя реализация)

Skeleton — иерархия костей, bind pose
AnimationClip — набор ключевых кадров
```

### Аудио (Audio)

```
AudioSystem (обёртка над miniaudio)
├── init()
├── playSound(buffer, volume, pan) → SoundHandle
├── playMusic(path, volume, loop)
├── stopSound(handle)
├── setListenerPosition(pos)  // для 3D (если нужен)
└── setVolume(category, volume)  // master, sfx, music
```

### Система частиц (Particles)

```
Particle (структура, не класс — данные для одной частицы)
├── position (vec3)
├── velocity (vec3)
├── color (vec4 — RGBA, alpha для fade out)
├── size (float)
├── rotation (float — для billboard'ов)
├── life (float — осталось жить, секунды)
└── max_life (float — для нормализации: age = 1 - life/max_life)

ParticleEmitter (описание поведения)
├── spawn_rate (float — частиц в секунду)
├── max_particles (int — потолок, обычно 50-500)
├── loop (bool — повторять или one-shot: взрыв, удар)
├── duration (float — время жизни эмиттера, для one-shot)
│
├── Начальные параметры (все — диапазон min/max для рандома):
│   ├── initial_velocity_min/max (vec3)
│   ├── initial_size_min/max (float)
│   ├── initial_color_start/end (vec4 — рандом между ними)
│   ├── initial_life_min/max (float)
│   └── initial_rotation_min/max (float)
│
├── Форма эмиттера (откуда спавнятся):
│   └── shape (enum: Point, Sphere, Box, Ring, Line)
│       с параметрами: radius, extents, direction
│
├── Модификаторы (что происходит за время жизни):
│   ├── gravity (vec3 — обычно {0, -9.8, 0} или {0, 0, 0})
│   ├── drag (float — 0.0 = нет, 0.95 = сильное замедление)
│   ├── color_over_life (ColorGradient — огонь: жёлтый→красный→чёрный)
│   ├── size_over_life (Curve — дым: маленький→большой; искры: большой→ноль)
│   ├── rotation_speed (float — вращение billboard'а)
│   └── fade_out_time (float — альфа → 0 за последние N секунд жизни)
│
├── Рендеринг:
│   ├── texture (Handle<Texture> — мягкий круг, дым, искра, пламя)
│   ├── blend_mode (enum: Alpha, Additive, SoftAdditive)
│   │   └── Additive для огня/магии, Alpha для дыма/пыли
│   └── billboard_mode (enum: ViewAligned, YAxisAligned, Velocity)
│       └── ViewAligned = всегда лицом к камере (стандарт)
│           YAxisAligned = стоит вертикально (трава, перо)
│           Velocity = вытянут по направлению движения (дождь, искры)
│
└── loadFromJson(path) — весь emitter описывается в JSON, не в коде

ParticleSystem (управляет всеми эмиттерами в сцене)
├── createEmitter(desc) → EmitterHandle
├── createEmitterAt(desc, position) → EmitterHandle  // спавн в точке
├── destroyEmitter(handle)
├── setPosition(handle, vec3) — привязать к объекту (факел, персонаж)
├── play(handle), stop(handle), pause(handle)
├── update(dt)
│   └── Для каждого эмиттера:
│       1. Спавн новых частиц (spawn_rate * dt)
│       2. Обновление живых: position += velocity * dt
│       3. Применение модификаторов: gravity, drag, color/size over life
│       4. Убить частицы с life <= 0
│       5. Для one-shot: уничтожить эмиттер когда все частицы мертвы
├── render(renderer)
│   └── Для каждого эмиттера:
│       1. Собрать instance data (pos, size, color, rotation) в буфер
│       2. Один instanced draw call на эмиттер (или batch по текстуре)
│       3. Billboard шейдер: quad * size, повёрнут к камере, текстура * color
└── getActiveParticleCount() → int  // для debug overlay
```

**Рендеринг — один шейдер на все частицы.**
Вершинный: берёт quad (4 вершины), масштабирует по size, поворачивает к камере (billboard),
сдвигает в position. Фрагментный: texture * color * alpha. Blend mode меняется per-emitter.
Instancing: один draw call рисует все частицы эмиттера.

**Вся настройка через JSON, не через код:**
```json
{
  "fire": {
    "spawn_rate": 30,
    "max_particles": 100,
    "loop": true,
    "shape": "sphere",
    "shape_radius": 0.1,
    "initial_velocity_min": [−0.2, 0.5, −0.2],
    "initial_velocity_max": [0.2, 1.5, 0.2],
    "initial_size_min": 0.1,
    "initial_size_max": 0.3,
    "initial_life_min": 0.3,
    "initial_life_max": 0.8,
    "gravity": [0, 0.5, 0],
    "drag": 0.1,
    "color_over_life": [
      [0.0, [1.0, 0.9, 0.3, 1.0]],
      [0.4, [1.0, 0.4, 0.1, 1.0]],
      [1.0, [0.2, 0.0, 0.0, 0.0]]
    ],
    "size_over_life": [[0.0, 1.0], [0.5, 1.5], [1.0, 0.0]],
    "texture": "particles/soft_circle.png",
    "blend_mode": "additive"
  }
}
```

**Готовые эффекты = комбинация эмиттеров:**
```
Факел = fire + smoke + sparks (3 эмиттера на одной позиции)
Удар мечом = slash_trail (one-shot, velocity-aligned) + sparks (one-shot)
Лечение = glow_rise (additive, вверх) + sparkle (alpha, вокруг)
Снег = snowflakes (spawn сверху за пределами экрана, gravity вниз + лёгкий drag)
Ходьба = dust_puff (one-shot, спавн у ног при каждом шаге)
```

**В Istok:** частицы на CPU есть (R2-22); формы, кривые цвета и размера, аддитив и файл эффекта — ИГ-08.

**Почему не брать готовую библиотеку:** CPU particle system на 200-500 частиц это ~200 строк
обновления + ~100 строк рендеринга + шейдер. Меньше чем разбираться в чужой библиотеке.
Плюс полный контроль: хочешь добавить модификатор "притяжение к точке" для магии — 5 строк.

### Сцена (Scene)

```
Transform
├── position (vec3)
├── rotation (quat)
├── scale (vec3)
├── localToWorld() → mat4
└── parent (для иерархии)

Scene
├── createEntity() → EntityId
├── destroyEntity(id)
├── addComponent<T>(entity, component)
├── getComponent<T>(entity) → T&
├── query<T1, T2, ...>() → итератор  // все сущности с этими компонентами
└── Простой ECS или "сумка компонентов" (не нужен Archetype ECS на старте)
```

**Не нужен полноценный ECS фреймворк (EnTT, flecs).** Для тактической RPG с десятками сущностей хватит простого: `unordered_map<EntityId, ComponentStorage>`. ECS фреймворки оптимизируют cache locality для тысяч сущностей — тебе это не нужно. Но интерфейс `entity + components` полезен для организации кода.

### Утилиты (Util)

```
Logger
├── info(), warn(), error()
├── вывод в консоль + файл
└── категории (engine, physics, render, game)

Math (или используем glm)
├── vec2, vec3, vec4, mat4, quat
├── AABB, Ray, Plane, Frustum
└── intersect(), lerp(), slerp()

FileSystem
├── readFile(path) → bytes
├── readText(path) → string
├── watchFile(path, callback)  // для hot-reload
└── getAssetPath(relative) → absolute
```

---

## Классы слоя GAME FRAMEWORK

Это рабочий черновик жанра, уже на Rust и поверх Istok, не на C++.
Движок отвечает на вопрос «как нарисовать меш и проиграть звук».
Фреймворк отвечает на вопрос «как устроены ход, разговор и переход между ними».

Сетка в разделах ниже — один разобранный вариант поля. Если тактика будет без клеток,
останутся ход, юниты, способности, диалоги, условия и эффекты, экраны и сохранения.
Караван и процедурные карты — тоже вариант мета-игры, не часть первого среза.

Писать это отдельным крейтом. В `engine_scene` и `engine_render` правила боя не класть.
Правила — чистый Rust без зависимости от `engine` (тесты без окна и GPU), склейка с движком —
тонкий крейт систем на `bevy_ecs`. Так выбор движка остаётся обратимым.
Что движок даёт фреймворку (луч из камеры, подсветка клеток, UI, строки, папка сохранений,
данные как ресурсы) — задачи ИГ итерации 5 в `docs/task.md`.

### Тактическая сетка (Tactical Grid)

```
CellCoord
├── row, col (int)
├── operator==, hash (для использования в map/set)
└── Простая структура, не класс

CellData
├── terrain_type (enum: Ground, Water, Wall, HighGround, Hazard)
├── elevation (int) — высота клетки (влияет на урон, обзор)
├── walkable (bool)
├── cover_value (int) — защита при стоянии на клетке
├── occupant (EntityId или nullopt) — кто стоит на клетке
└── visual_state (enum: Normal, Highlighted, Reachable, AttackTarget, Path)

TacticalGrid
├── create(width, height, cell_size)
├── getCell(coord) → CellData&
├── worldToCell(position) → CellCoord
├── cellToWorld(coord) → vec3  // центр клетки в мировых координатах
├── isValid(coord) → bool
├── isWalkable(coord) → bool
├── isOccupied(coord) → bool
├── getNeighbors(coord) → CellCoord[]  // 4 или 6 направлений
├── getReachableCells(coord, move_range) → CellCoord[]  // BFS по доступному движению
├── getAttackTargets(coord, attack_range) → CellCoord[]
├── findPath(from, to) → CellCoord[]  // A* с учётом terrain cost
├── getLine(from, to) → CellCoord[]  // для проверки line-of-sight
├── hasLineOfSight(from, to) → bool  // можно ли видеть / стрелять
├── highlightCells(cells[], color)
├── clearHighlights()
└── loadFromJson(path) — загрузка карты из файла данных
```

**Почему terrain и elevation:** даже в Banner Saga ландшафт влияет на бой. Высота даёт бонус к урону/обзору, разные поверхности замедляют или ускоряют. Это превращает скучную плоскую сетку в тактически интересную карту с минимальными усилиями.

**Зачем getReachableCells отдельно от findPath:** игроку нужно видеть ВСЕ клетки куда юнит может дойти (BFS), а путь нужен только когда он выбрал конкретную клетку. Два разных алгоритма: BFS для зоны, A* для маршрута.

### Система ходов (Turn System)

```
TurnPhase (enum)
├── SelectUnit       — игрок выбирает юнита (или авто-выбор по initiative)
├── SelectAction     — выбор действия: Move, Attack, Ability, Wait, Item
├── SelectTarget     — выбор цели (клетка для движения, враг для атаки)
├── ExecuteAction    — проигрывание анимации действия
├── ResolveEffects   — применение урона, эффектов, проверка смерти
└── EndTurn          — переход к следующему юниту

ActionType (enum)
├── Move, Attack, Ability, Wait, Item, Flee

TurnManager
├── startBattle(units[], grid)
├── endBattle() → BattleResult (Victory, Defeat, Flee)
├── getCurrentUnit() → Unit&
├── getCurrentPhase() → TurnPhase
├── getPhaseData() → PhaseContext  // какие клетки подсвечены, какие цели доступны
├── submitAction(action) — игрок или AI подтверждает действие
├── undo() — отмена последнего действия (только для Move до атаки)
├── isPlayerTurn() → bool
├── getRoundNumber() → int
├── getTurnOrder() → Unit[]  // отсортировано по initiative
├── onPhaseChanged(callback)
├── onTurnStarted(callback)
├── onTurnEnded(callback)
├── onBattleEnded(callback)
└── update(dt) — тикает state machine фаз
```

**Почему TurnPhase как state machine:** каждая фаза определяет что показывать на экране и какой input принимать. В SelectTarget подсвечены клетки, клик = выбор цели. В ExecuteAction input заблокирован, играет анимация. Без state machine эта логика превращается в спагетти из if'ов.

**Зачем undo:** Banner Saga позволяет отменить движение пока ты не атаковал. Это критически важно для тактического feel — игрок не боится экспериментировать.

### Боевая система (Combat)

```
UnitStats
├── health, max_health
├── strength (часто == урону в Banner Saga)
├── armor (поглощает урон)
├── willpower (ресурс для способностей)
├── initiative (определяет порядок ходов)
├── move_range (сколько клеток за ход)
├── attack_range (1 = ближний бой, >1 = дальний)
└── Все значения — int, не float (тактика любит точные числа)

DamageResult
├── damage_dealt (int)
├── armor_damage (int)
├── was_critical (bool)
├── was_miss (bool)
├── triggered_effects[] (StatusEffect)
└── target_killed (bool)

StatusEffect
├── type (enum: Poison, Burn, Stun, Shield, Haste, Slow, ...)
├── duration (int — ходов)
├── value (int — сила эффекта)
├── source (EntityId — кто наложил)
├── onApply(unit), onTick(unit), onRemove(unit) — callbacks
└── stackable (bool)

Ability
├── id (string)
├── name, description, icon
├── cost (willpower или другой ресурс)
├── range (int)
├── area (enum: Single, Line, Cone, Cross, Circle)
├── area_size (int)
├── effects[] — что происходит при использовании
├── cooldown (int — ходов)
├── target_filter (enum: Enemy, Ally, Self, EmptyCell, Any)
├── canUse(unit, target, grid) → bool
└── getAffectedCells(origin, target, grid) → CellCoord[]

CombatSystem
├── attack(attacker, target) → DamageResult
├── useAbility(unit, ability, targets[]) → AbilityResult
├── calculateDamage(attacker, target) → int  // формула урона
├── calculateHitChance(attacker, target) → float
├── applyEffect(unit, effect)
├── tickEffects(unit) — вызывается в начале хода юнита
├── removeExpiredEffects(unit)
├── checkDeath(unit) → bool
├── getValidTargets(unit, ability, grid) → EntityId[]
├── getAbilityPreview(unit, ability, target) → DamagePreview  // "покажи сколько урона будет"
└── onDamageDealt(callback), onUnitKilled(callback), onEffectApplied(callback)
```

**Почему DamagePreview отдельно:** игрок наводит мышь на врага — видит "12-15 dmg, 85% hit". Это ОБЯЗАТЕЛЬНО для тактической игры. Без этого игрок играет вслепую. Preview считается по той же формуле что и реальный урон, но без рандома.

**Формула урона (пример в духе Banner Saga):**
```
если атака по здоровью:
  damage = attacker.strength - target.armor
  damage = max(1, damage)  // минимум 1

если атака по броне:
  armor_damage = специальное значение способности
  target.armor -= armor_damage

при смерти юнита: strength падает с здоровьем
  → слабые юниты бьют слабее → добивание важно тактически
```

### Юнит (Unit)

```
UnitDefinition (данные из JSON — шаблон)
├── id (string: "viking_warrior", "archer_elf")
├── display_name, portrait
├── model_path, animation_set
├── base_stats (UnitStats)
├── abilities[] (ability ids)
├── passive (особая механика юнита)
└── faction (enum: Player, Enemy, Neutral)

Unit (живой экземпляр в бою)
├── definition (ссылка на UnitDefinition)
├── current_stats (UnitStats — изменяемые)
├── active_effects[] (StatusEffect)
├── ability_cooldowns (map<ability_id, turns_left>)
├── position (CellCoord — текущая клетка)
├── entity (EntityId — ссылка на сущность в Scene для рендера)
├── has_moved (bool), has_attacked (bool) — что сделал за ход
├── is_alive() → bool
├── canAct() → bool (не stunned, не мёртв)
├── resetTurn() — сброс флагов в начале хода
└── level, experience (если есть прогрессия)
```

**Разделение Definition и Unit:** Definition — это "рецепт" из JSON. Unit — конкретный экземпляр в бою с текущим HP и эффектами. Один Definition может породить несколько Unit'ов (например, три вражеских лучника).

### AI (Искусственный интеллект)

```
AIAction
├── type (ActionType: Move, Attack, Ability, Wait)
├── target_cell (CellCoord)
├── target_unit (EntityId)
├── ability (Ability — если type == Ability)
└── score (float — насколько хорошее это действие)

ThreatMap
├── calculate(grid, enemies[]) → float[][]
├── Каждая клетка = сумма угроз от врагов (урон × вероятность × 1/расстояние)
└── Используется для: куда НЕ ходить, кого защищать

AIController
├── thinkForUnit(unit, grid, allies[], enemies[]) → AIAction
├── Внутри — Utility AI (простой и мощный для тактики):
│   ├── generateAllPossibleActions(unit, grid) → AIAction[]
│   ├── scoreAction(action, context) → float
│   │   ├── scoreDamage(action) — сколько урона нанесёт
│   │   ├── scoreSafety(action, threat_map) — насколько безопасна позиция после
│   │   ├── scoreHealing(action) — ценность лечения раненых союзников
│   │   ├── scorePositioning(action) — занять высоту, прикрыть союзника
│   │   └── scoreFinishOff(action) — бонус за добивание (вражеский урон снизится)
│   └── pickBest(scored_actions[]) → AIAction (с небольшим рандомом для разнообразия)
├── difficulty (enum: Easy, Normal, Hard)
│   └── Easy: рандом больше, не всегда оптимальный ход
│       Hard: точный расчёт, фокусирует слабых
└── personality (enum: Aggressive, Defensive, Balanced)
    └── Меняет веса scoring-функций
```

**Почему Utility AI, а не Behaviour Tree:** для пошаговой тактики Utility AI идеален. У тебя конечное число действий за ход, каждое можно оценить числом, и выбрать лучшее. Behaviour Tree лучше для real-time AI где нужна реактивность. MCTS (Monte Carlo Tree Search) — тоже хороший вариант, но сложнее в реализации, оставь на потом.

**ThreatMap — секретное оружие хорошего тактического AI.** Без неё AI тупо бежит на ближайшего врага. С ней — обходит опасные зоны, не лезет под перекрёстный огонь, защищает раненых.

### Диалоговая система (Dialogue)

```
DialogueNode
├── id (string)
├── speaker (string — имя или id персонажа)
├── portrait_emotion (enum: Neutral, Angry, Sad, Happy, Surprised)
├── text (string — реплика)
├── options[] → DialogueOption
└── auto_next (string — id следующего узла, если нет выборов)

DialogueOption
├── text (string — текст варианта ответа)
├── next_node_id (string)
├── condition (Condition — показывать ли этот вариант)
└── effects[] (Effect — что происходит при выборе)

Condition (JSON-описываемое)
├── type: "has_flag", "stat_check", "has_item", "unit_alive"
├── params: { flag: "saved_village" } или { stat: "willpower", min: 5 }
└── evaluate(game_state) → bool

Effect (JSON-описываемое)
├── type: "set_flag", "give_item", "modify_stat", "start_battle",
│         "add_unit", "remove_unit", "play_sound", "camera_pan"
├── params: { flag: "chose_mercy", value: true }
└── execute(game_state, engine)

DialogueTree
├── nodes (map<string, DialogueNode>)
├── start_node_id (string)
└── loadFromJson(path)

DialogueSystem
├── startDialogue(tree_id)
├── getCurrentNode() → DialogueNode
├── getAvailableOptions() → DialogueOption[]  // отфильтрованы по conditions
├── chooseOption(index) — применяет effects, переходит к следующему узлу
├── isActive() → bool
├── isFinished() → bool
├── onDialogueStarted(callback)
├── onDialogueEnded(callback)
├── onChoiceMade(callback)  // для логирования, аналитики
└── skip() — пропуск текущей реплики (ускоряет typewriter effect)
```

**Condition + Effect — ключевая архитектура.** Весь сценарий описывается в JSON, без единой строки C++ для конкретных квестов. Condition проверяет состояние мира, Effect его меняет. Новый квест = новый JSON файл, не перекомпиляция.

Пример JSON диалога:
```json
{
  "start": "node_1",
  "nodes": {
    "node_1": {
      "speaker": "village_elder",
      "portrait_emotion": "sad",
      "text": "Враги приближаются. Что нам делать?",
      "options": [
        {
          "text": "Будем сражаться!",
          "next": "node_fight",
          "effects": [{ "type": "set_flag", "params": { "flag": "chose_fight" } }]
        },
        {
          "text": "Нужно отступить и сохранить людей.",
          "next": "node_retreat",
          "effects": [{ "type": "modify_stat", "params": { "stat": "morale", "delta": -10 } }]
        },
        {
          "text": "[Willpower > 5] Я знаю другой путь.",
          "next": "node_secret",
          "condition": { "type": "stat_check", "params": { "stat": "willpower", "min": 5 } }
        }
      ]
    }
  }
}
```

### Камера (Camera Controller)

```
CameraMode (enum)
├── Battle      — изометрический вид сверху, следит за текущим юнитом
├── Exploration  — свободное перемещение по карте мира
├── Dialogue     — фокус на говорящих персонажах, плавные переходы
└── Cinematic    — скриптовые пролёты для катсцен

CameraController
├── setMode(mode) — плавный переход между режимами
├── followTarget(entity, offset, damping)
├── panTo(position, duration, easing)
├── zoomTo(level, duration)
├── shake(intensity, duration, decay)  // при ударах, взрывах
├── setBounds(AABB) — ограничение области (не улетать за карту)
├── getViewProjection() → mat4
├── screenToWorldRay(pixel) → Ray  // для клика по клетке
├── worldToScreen(point) → vec2  // для UI-маркеров над головами
├── update(dt)
└── Внутри: текущая позиция интерполируется к целевой (smooth damp)
```

**screenToWorldRay — критически важна.** Игрок кликает по экрану → нужно понять какую клетку он выбрал. Это raycast из камеры через пиксель в мировое пространство → пересечение с плоскостью сетки → CellCoord.

### Система квестов и прогрессии (Progression)

```
QuestStatus (enum)
├── Unknown, Available, Active, Completed, Failed

Quest
├── id (string)
├── title, description
├── objectives[] → QuestObjective
├── prerequisites (Condition[] — когда квест становится Available)
├── rewards[] (Effect[] — при завершении)
└── on_fail_effects[] (Effect[])

QuestObjective
├── id (string)
├── description ("Победите 3 бандитов", "Поговорите со старейшиной")
├── type (enum: DefeatEnemies, TalkTo, ReachLocation, CollectItem, SurviveRounds)
├── params: { count: 3, target: "bandit" }
├── current_progress (int)
├── required_progress (int)
└── isComplete() → bool

QuestManager
├── loadQuests(path) — все квесты из JSON
├── update(game_state) — проверяет prerequisites, обновляет статусы
├── getActiveQuests() → Quest[]
├── getAvailableQuests() → Quest[]
├── advanceObjective(quest_id, objective_id, amount)
├── completeQuest(quest_id) — применяет rewards
├── failQuest(quest_id)
├── onQuestActivated(callback)
├── onQuestCompleted(callback)
└── onObjectiveProgress(callback)  // для UI-нотификаций
```

### Караван / Мета-прогрессия (Overworld)

```
CaravanState (для путешествия между боями, как в Banner Saga)
├── supplies (int — еда, расходуется каждый день)
├── morale (int — влияет на боевые характеристики)
├── population (int — гражданские, нужно защищать)
├── day_count (int)
├── roster[] → Unit[] — доступные бойцы
├── inventory[] → Item[]
├── current_location (string — id точки на карте)
└── events_seen (set<string> — чтобы не повторять)

WorldMap
├── locations[] → MapLocation { id, name, position, type, connections[] }
├── getCurrentLocation() → MapLocation
├── getConnections(location) → MapLocation[]
├── travel(from, to) — расход supplies, случайные события
├── getDistance(from, to) → int (дни пути)
└── loadFromJson(path)

RandomEvent
├── id, text, options[]
├── condition (Condition — при каких обстоятельствах может выпасть)
├── weight (float — вероятность)
└── По сути мини-диалог, переиспользует DialogueSystem
```

**Караван — это то, что делает Banner Saga больше чем просто тактикой.** Управление ресурсами между боями создаёт напряжение: потратить еду на лечение или экономить на дорогу? Взять ещё бойцов — больше ртов кормить. Это простая механика но она связывает бои в единое повествование.

### UI Framework (Игровой)

```
UIScreen (абстрактный)
├── onEnter() — вызывается при pushScreen
├── onExit() — вызывается при popScreen
├── onUpdate(dt)
├── onRender(renderer)
├── onInput(event) → bool (consumed?)
└── isOverlay (bool) — рисовать поверх предыдущего экрана

Конкретные экраны:
├── MainMenuScreen
├── BattleScreen (тактическая сетка, HUD юнитов, кнопки действий)
├── DialogueScreen (портреты, текст, варианты ответа)
├── WorldMapScreen (карта, караван, UI ресурсов)
├── CharacterScreen (инвентарь, характеристики, прокачка)
├── PauseScreen (overlay)
└── BattleResultScreen (итоги боя, опыт, лут)

UIManager
├── pushScreen(screen)
├── popScreen()
├── replaceScreen(screen)  // pop + push атомарно
├── getCurrentScreen() → UIScreen
├── update(dt) — обновляет верхний экран (и overlay'и)
├── render(renderer) — рисует стек снизу вверх
├── handleInput(event) — передаёт верхнему экрану
└── transition(type, duration) — fade, slide, etc.

UIWidget (базовые элементы для экранов)
├── Button { text, onClick, enabled, hovered }
├── Label { text, font, color, align }
├── Image { texture, tint }
├── ProgressBar { value, max, color }
├── Panel { children[], layout }
├── Tooltip { text, показывается при hover }
└── Layout: простой vertical/horizontal stack, не нужен flexbox
```

**UIScreen как стек — проверенный паттерн.** Push PauseScreen поверх BattleScreen — бой виден но затемнён, пауза сверху. Pop — возврат к бою. Это проще чем state machine для UI и покрывает 95% случаев.

### Система сохранений (Save/Load)

```
SaveData (сериализуемая структура)
├── version (int — для миграции при обновлениях)
├── caravan_state (CaravanState)
├── quest_states (map<quest_id, QuestStatus + progress>)
├── story_flags (map<string, variant<bool, int, string>>)
├── roster (Unit[] — все персонажи с текущими stats)
├── world_map_state (текущая локация, открытые пути)
├── playtime (float — секунды)
└── timestamp (когда сохранено)

SaveManager
├── save(slot, save_data) — сериализация в JSON → файл
├── load(slot) → SaveData
├── getSlotInfo(slot) → { exists, timestamp, chapter_name, playtime }
├── deleteSave(slot)
├── getAutoSave() → SaveData
├── autoSave(save_data) — после ключевых событий
├── migrate(old_data, old_version) → SaveData  // обратная совместимость
└── MAX_SLOTS = 3-5 + 1 autosave
```

**Версионирование save — делай с первого дня.** Когда ты добавишь новое поле в CaravanState через три месяца, старые сейвы не должны ломаться. `migrate()` проверяет версию и добавляет дефолтные значения для новых полей.

### Система событий игрового мира (Game Events)

```
GameEvent (связывает все системы)
├── UnitDied { unit_id, killer_id }
├── BattleStarted { map_id, enemies[] }
├── BattleEnded { result, survivors[] }
├── DialogueChoice { dialogue_id, node_id, option_index }
├── QuestCompleted { quest_id }
├── DayPassed { day_number, supplies_remaining }
├── LocationReached { location_id }
├── ItemAcquired { item_id, quantity }
└── MoraleChanged { old_value, new_value }

GameEventBus (отдельный от движкового EventBus)
├── subscribe<EventType>(callback)
├── publish(event)
└── Связывает системы без прямых зависимостей:
    QuestManager подписан на UnitDied → обновляет "убей 3 бандитов"
    DialogueSystem подписан на BattleEnded → запускает послебоевой диалог
    CaravanState подписан на DayPassed → расход еды
    UIManager подписан на MoraleChanged → показывает нотификацию
```

**GameEventBus — клей Game Framework.** Без него CombatSystem должен напрямую вызывать QuestManager, DialogueSystem, UIManager — и получается спагетти. С ним каждая система независима и подписывается на то что ей интересно.

---

## Зависимости между классами Game Framework

```
                     GameEventBus (все подписаны)
                    /    |     |      \       \
            TurnManager  |  QuestMgr  |   CaravanState
                |        |     |      |        |
           CombatSystem  |     |   SaveMgr  WorldMap
           /    |    \   |     |
    UnitStats  Ability  StatusEffect
                         |
                    AIController
                    /         \
            ThreatMap      Utility AI scoring
                    
           TacticalGrid (используется CombatSystem, AIController, CameraController)
                    
           DialogueSystem ←── DialogueTree ←── JSON файлы
                |
           Condition + Effect (используются и в квестах, и в диалогах, и в событиях)
                    
           UIManager → стек UIScreen'ов
                |
           CameraController (UIManager говорит камере куда смотреть при смене экранов)
```

---

## Сэмплы для Game Framework

Сэмплы движка 01–11 закрыты Istok. Дальше — фреймворк.
Sample 12 завязан на сетку: начинать его, только если поле так и выберем.
Бой, диалог и вертикальный срез главы от сетки не зависят.

### Sample 12 — Grid + Movement (3-5 дней)
**Цель:** Полноценная тактическая сетка с terrain, подсветкой, pathfinding
**Что пишешь:** TacticalGrid, CellData, A* с terrain cost
**Результат:** Клик по юниту → подсвечиваются reachable cells → клик по клетке → юнит идёт по пути
**Проверяет:** pathfinding, grid↔world конвертация, визуализация

### Sample 13 — Combat (5-7 дней)
**Цель:** Полный боевой цикл с уроном, способностями, смертью
**Что пишешь:** CombatSystem, UnitStats, Ability, TurnManager
**Результат:** Два отряда бьются, ходят по очереди, можно атаковать и использовать способности, юниты умирают
**Проверяет:** формула урона, turn flow, game over condition

### Sample 14 — AI (3-5 дней)
**Цель:** AI играет за врагов осмысленно
**Что пишешь:** AIController, ThreatMap, scoring functions
**Результат:** Враги не стоят на месте, атакуют слабых, отступают при низком HP
**Проверяет:** Utility AI, ThreatMap, разные personality

### Sample 15 — Dialogue (3-5 дней)
**Цель:** Диалоги с ветвлениями и последствиями
**Что пишешь:** DialogueSystem, DialogueTree, Condition, Effect, DialogueScreen
**Результат:** Диалог загружается из JSON, варианты фильтруются по conditions, выбор меняет game_state
**Проверяет:** data-driven диалоги, condition/effect система

### Sample 16 — Full Vertical Slice (7-14 дней)
**Цель:** Одна законченная глава: карта → диалог → бой → результат → следующая точка
**Что пишешь:** WorldMap, CaravanState, UIManager со всеми экранами, SaveManager
**Результат:** 15-20 минут играбельного контента
**Проверяет:** ВСЕ системы работают вместе, можно сохраниться и загрузиться

```
Таймлайн Game Framework:
Сэмплы 11-14:  ~3-4 недели
Сэмпл 15:      ~1-2 недели
                ─────────────
Итого:          ~4-6 недель от начала Game Framework

Суммарно от старта до Vertical Slice: ~10-15 недель (2.5-4 месяца)
```

---

## Слой GAME (конкретный контент)

Движок не знает про игру. Framework не знает про конкретных персонажей.
Game — это то, что делает ТВОЮ игру твоей: кто герои, какой сюжет, как выглядит, какой баланс.
Здесь почти нет сложного кода — в основном данные, конфигурация и склейка.

### Точка входа и жизненный цикл

```
main.cpp
├── создаёт Engine
├── создаёт GameApp
├── engine.run(gameApp)  // передаёт управление

GameApp (реализует интерфейс движка Application)
├── onInit()
│   ├── загрузка глобальных ассетов (шрифты, UI-атлас, общие шейдеры)
│   ├── загрузка game config (settings.json)
│   ├── инициализация GameEventBus, QuestManager, CaravanState
│   ├── SteamAPI_Init()
│   └── pushScreen(MainMenuScreen)
├── onUpdate(dt)
│   ├── UIManager.update(dt)
│   ├── текущий экран обновляет нужные системы
│   └── autoSave при смене локации / после боя
├── onRender()
│   ├── Renderer.beginFrame()
│   ├── текущий экран рендерит сцену
│   ├── UIManager.render()
│   ├── ImGui overlay (debug, только dev build)
│   └── Renderer.endFrame()
├── onShutdown()
│   ├── autoSave
│   ├── SteamAPI_Shutdown()
│   └── освобождение ресурсов
└── onWindowEvent(event) — resize, focus lost (auto-pause)
```

### Состояния игры (Game States)

```
GameState (enum — верхнеуровневый state machine)
├── MainMenu
├── WorldMap       — путешествие между точками, управление караваном
├── Dialogue       — разговор с NPC, выбор
├── PreBattle      — расстановка юнитов перед боем
├── Battle         — тактический бой
├── BattleResult   — итоги, опыт, лут
├── Camp           — отдых: лечение, прокачка, разговоры
├── GameOver
└── Credits

GameStateManager
├── changeState(new_state)
├── getCurrentState() → GameState
├── onStateChanged(callback)
└── Каждый state знает какие UIScreen'ы показывать и какие системы тикать
```

**Почему GameState отдельно от UIScreen:** один GameState может использовать несколько экранов. Battle = BattleScreen + иногда DialogueScreen (mid-battle dialogue) + PauseScreen overlay. GameState управляет логикой, UIScreen — отображением.

### Конкретные персонажи и контент

```
game/data/
├── config/
│   ├── settings.json          — разрешение, громкость, язык
│   └── balance.json           — глобальные множители, формулы
│
├── units/
│   ├── heroes.json            — игровые персонажи
│   │   └── { id: "rook", name: "Рук", class: "warrior",
│   │         model: "models/rook.glb", portrait: "ui/rook.png",
│   │         base_stats: { hp: 12, str: 10, armor: 8, will: 4, init: 6, move: 3 },
│   │         abilities: ["heavy_strike", "shield_wall", "rally"] }
│   ├── enemies.json           — враги по типам
│   └── classes.json           — классы: какие статы растут при level up
│
├── abilities/
│   └── abilities.json         — все способности
│       └── { id: "heavy_strike", name: "Тяжёлый удар",
│             cost: 2, range: 1, area: "single",
│             effects: [{ type: "damage", formula: "str * 1.5 - target.armor" }],
│             animation: "attack_heavy", sound: "sfx/heavy_hit.wav" }
│
├── items/
│   └── items.json             — предметы: расходники, экипировка
│
├── maps/
│   ├── chapter1_forest.json   — тактическая карта
│   │   └── { width: 12, height: 8, cell_size: 1.0,
│   │         cells: [{ row: 0, col: 0, terrain: "ground", elevation: 0 }, ...],
│   │         player_spawns: [[1,1], [1,2], [2,1]],
│   │         enemy_spawns: [{ unit: "dredge_grunt", pos: [10,5] }, ...],
│   │         objectives: [{ type: "defeat_all" }] }
│   └── chapter2_bridge.json
│
├── dialogues/
│   ├── chapter1_intro.json
│   ├── chapter1_choice.json
│   └── camp_conversations/
│       ├── rook_alette_01.json
│       └── ...
│
├── quests/
│   └── quests.json            — все квесты и objectives
│
├── campaign/
│   └── campaign.json          — структура кампании
│       └── { chapters: [
│             { id: "ch1", title: "Падение",
│               sequence: [
│                 { type: "dialogue", data: "chapter1_intro" },
│                 { type: "travel", from: "city", to: "forest" },
│                 { type: "event", data: "ambush_event" },
│                 { type: "battle", map: "chapter1_forest" },
│                 { type: "dialogue", data: "chapter1_choice" },
│                 { type: "camp" }
│               ] } ] }
│
└── events/
    └── random_events.json     — случайные события в пути
        └── { id: "wounded_stranger", weight: 0.3,
              condition: { type: "stat_check", params: { stat: "supplies", min: 5 } },
              dialogue: "events/wounded_stranger.json" }
```

### Конкретные UI-экраны

```
MainMenuScreen
├── "Новая игра", "Продолжить", "Настройки", "Выход"
├── Фоновая сцена (3D или арт)
└── При "Продолжить" → SaveManager.getSlotInfo() → показать слоты

WorldMapScreen
├── Рендерит WorldMap (точки + пути)
├── Панель каравана: supplies, morale, population, day
├── Клик по следующей точке → travel → расход supplies → random event?
└── Кнопка "Лагерь" → CampScreen

BattleScreen
├── Рендерит TacticalGrid + юнитов
├── HUD: текущий юнит, HP/armor/will, порядок ходов
├── Панель действий: Move, Attack, Ability[], Wait
├── При наведении на врага: DamagePreview
├── Анимация действий (ожидание завершения перед следующим ходом)
└── End turn кнопка

PreBattleScreen
├── Выбор юнитов из roster (max N на карту)
├── Расстановка на spawn points
├── Обзор карты и позиций врагов
└── Кнопка "Начать бой"

CampScreen
├── Список юнитов → клик → CharacterScreen
├── Разговоры (доступные camp dialogues)
├── Магазин / крафт (если есть)
├── Кнопка "Продолжить путь"
└── Rest: лечение за supplies

CharacterScreen
├── Портрет, класс, уровень
├── Статы (с подсветкой изменений)
├── Способности (с описаниями)
├── Экипировка (слоты + инвентарь)
└── Level up: выбор прокачки

DialogueScreen
├── Портрет говорящего (с эмоцией)
├── Текст с typewriter-эффектом
├── Варианты ответа (filtered by conditions)
├── Клик / пробел = skip typewriter / next node
└── При effect "start_battle" → GameStateManager.changeState(PreBattle)

BattleResultScreen
├── Победа / Поражение
├── Выжившие юниты, полученный опыт
├── Level up'ы (если есть)
├── Найденные предметы
└── Кнопка "Продолжить" → следующий шаг campaign sequence

PauseScreen (overlay)
├── "Продолжить", "Сохранить", "Загрузить", "Настройки", "В меню"
└── Затемнение фона
```

### Steam-интеграция

```
SteamIntegration (синглтон или часть GameApp)
├── init() → SteamAPI_Init()
├── shutdown() → SteamAPI_Shutdown()
├── update() → SteamAPI_RunCallbacks()  // вызывать каждый кадр
├── unlockAchievement(id)
├── setStatInt(name, value)  // "battles_won", "units_lost"
├── uploadSave(slot) → Steam Cloud
├── downloadSave(slot) → Steam Cloud
├── isOverlayActive() → bool  // пауза когда оверлей открыт
└── getCurrentLanguage() → string  // для локализации
```

### Конкретные шейдеры (стиль игры)

```
game/assets/shaders/
├── cel_shading.wgsl          — стилизованное освещение (Genshin-like)
│   └── Дискретные ступени освещения вместо плавного gradient
├── outline.wgsl              — контуры вокруг персонажей
│   └── Два прохода: основной + edge detection или inverted hull
├── grid_overlay.wgsl         — подсветка клеток на сетке
│   └── Полупрозрачные цветные квады поверх terrain
├── unit_highlight.wgsl       — подсветка выбранного юнита (rim light)
├── fog_of_war.wgsl           — затемнение неисследованных областей
├── damage_flash.wgsl         — белая вспышка при получении урона
├── ui_sdf_text.wgsl          — SDF-рендеринг шрифтов для чёткого UI
└── post_process.wgsl         — vignette, color grading, bloom (опционально)
```

**Cel shading + outline — минимум для стилизованного 3D.** Два шейдера превращают generic PBR в узнаваемый арт-стиль. Дёшево в реализации, огромная отдача по визуалу. Можно начать с Blinn-Phong и добавить cel shading позже — это замена одной строки в шейдере (step() вместо плавного diffuse).

### Локализация (на потом, но архитектура сразу)

```
Все строки в игре через ключи, не хардкод:
├── ui_strings.json: { "btn_attack": "Атака", "btn_wait": "Ждать", ... }
├── dialogues уже через JSON — просто делаешь второй файл для EN
└── TextManager.get("btn_attack") → строка на текущем языке

Не нужно реализовывать сейчас — но если все строки в JSON с первого дня,
добавить второй язык потом = скопировать JSON и перевести.
```

---

## Физическая структура проекта

Архив раскладки C++ (CMake, `engine/` как submodule, `.h` рядом с `.cpp`).
Сейчас движок — workspace Istok. Игра — отдельный крейт на Rust, который зависит от `engine`.
Дерево ниже не создаём.

```
project/
├── CMakeLists.txt                 # Корневой, собирает всё
│
├── engine/                        # git submodule (отдельный репо)
│   ├── CMakeLists.txt             # Собирается как static lib
│   ├── src/                       # .h и .cpp рядом (не разделять include/ и src/)
│   │   ├── core/
│   │   │   ├── Engine.h / Engine.cpp
│   │   │   ├── Clock.h / Clock.cpp
│   │   │   └── EventBus.h / EventBus.cpp
│   │   ├── platform/
│   │   │   ├── Window.h / Window.cpp
│   │   │   └── InputState.h / InputState.cpp
│   │   ├── graphics/
│   │   │   ├── Renderer.h / Renderer.cpp
│   │   │   ├── GpuDevice.h / GpuDevice.cpp
│   │   │   ├── Mesh.h / Mesh.cpp
│   │   │   ├── Material.h / Material.cpp
│   │   │   ├── Texture.h / Texture.cpp
│   │   │   ├── Camera.h / Camera.cpp
│   │   │   └── ShaderManager.h / ShaderManager.cpp
│   │   ├── assets/
│   │   │   ├── AssetManager.h / AssetManager.cpp
│   │   │   └── Handle.h
│   │   ├── physics/
│   │   │   └── PhysicsWorld.h / PhysicsWorld.cpp
│   │   ├── animation/
│   │   │   └── AnimationSystem.h / AnimationSystem.cpp
│   │   ├── audio/
│   │   │   └── AudioSystem.h / AudioSystem.cpp
│   │   ├── particles/
│   │   │   └── ParticleSystem.h / ParticleSystem.cpp
│   │   ├── scene/
│   │   │   ├── Scene.h / Scene.cpp
│   │   │   └── Transform.h / Transform.cpp
│   │   └── util/
│   │       ├── Logger.h / Logger.cpp
│   │       ├── Math.h              # header-only или с .cpp
│   │       └── FileSystem.h / FileSystem.cpp
│   └── third_party/               # Вендоры (submodules или FetchContent)
│       ├── dawn/                  # WebGPU реализация (C++, Google)
│       ├── SDL3/
│       ├── jolt/
│       ├── ozz-animation/
│       ├── miniaudio/             # header-only
│       ├── stb/                   # header-only
│       ├── cgltf/                 # header-only
│       ├── glm/                   # header-only
│       └── imgui/
│
├── game/
│   ├── CMakeLists.txt             # Собирается как executable
│   ├── include/game/
│   │   ├── framework/
│   │   │   ├── TacticalGrid.h
│   │   │   ├── TurnManager.h
│   │   │   ├── CombatSystem.h
│   │   │   ├── DialogueSystem.h
│   │   │   ├── AIController.h
│   │   │   ├── CameraController.h
│   │   │   ├── UIManager.h
│   │   │   └── GameState.h
│   │   └── app/
│   │       └── GameApp.h
│   ├── src/
│   │   ├── framework/
│   │   ├── app/
│   │   └── main.cpp
│   └── assets/
│       ├── models/
│       ├── textures/
│       ├── shaders/               # .wgsl файлы
│       ├── sounds/
│       ├── fonts/
│       └── data/
│           ├── characters.json
│           ├── abilities.json
│           ├── dialogues/
│           └── maps/
│
├── samples/                       # Сэмплы для проверки прогресса
│   ├── CMakeLists.txt
│   ├── 01_window/                 # SDL3 окно + wgpu clear color
│   ├── 02_triangle/               # Первый шейдер, вершинный буфер
│   ├── 03_textured_quad/          # Загрузка текстуры, UV
│   ├── 04_mesh_loading/           # glTF загрузка, 3D камера
│   ├── 05_lighting/               # Forward rendering, один свет
│   ├── 06_particles/              # Система частиц, факел
│   ├── 07_animation/              # Скелетная анимация, персонаж
│   ├── 08_physics/                # Jolt интеграция, raycast
│   ├── 09_audio/                  # Звуки + музыка
│   ├── 10_scene/                  # Несколько объектов, иерархия
│   └── 11_tactical_grid/          # Первый игровой прототип
│
└── tools/                         # Утилиты (необязательно)
    ├── asset_converter/           # Конвертация ассетов в свой формат
    └── dialogue_editor/           # Простой редактор диалогов (позже)
```

---

## Сэмплы: порядок и что каждый проверяет

Архив. Сэмплы 01–10 — это путь «написать движок». Он пройден в Istok, заново не делаем.

### Sample 01 — Window (1-2 дня)
**Цель:** SDL3 окно + wgpu инициализация + clear color
**Что пишешь:** Window, GpuDevice (частично), Engine::run() с пустым циклом
**Результат:** Окно с заливкой цветом, ESC закрывает
**Проверяет:** сборка работает, вендоры подключены, wgpu surface создаётся

### Sample 02 — Triangle (2-3 дня)
**Цель:** Первый шейдер, vertex buffer, draw call
**Что пишешь:** ShaderManager, Renderer::beginFrame/endFrame, простой pipeline
**Результат:** Цветной треугольник на экране
**Проверяет:** шейдерная компиляция, GPU pipeline, вершинные буферы

### Sample 03 — Textured Quad (2-3 дня)
**Цель:** Загрузка текстуры, UV-координаты, bind groups
**Что пишешь:** TextureLoader, Texture, BindGroup setup, Material (базовый)
**Результат:** Картинка на экране (спрайт)
**Проверяет:** загрузка ассетов работает, текстуры биндятся

### Sample 04 — Mesh Loading (3-5 дней)
**Цель:** Загрузка glTF модели, 3D-камера, depth buffer
**Что пишешь:** MeshLoader (cgltf), Mesh, Camera, projection/view матрицы
**Результат:** 3D-модель вращается на экране
**Проверяет:** glTF pipeline, 3D рендеринг работает, z-buffer

### Sample 05 — Lighting (3-5 дней)
**Цель:** Forward rendering с нормалями, один directional light
**Что пишешь:** Lighting шейдер (WGSL), нормали в вершинах, uniform buffers для света
**Результат:** Модель с освещением, можно вращать свет
**Проверяет:** шейдеры посложнее, uniform buffers, базовый PBR или Blinn-Phong

### Sample 06 — Particles (3-4 дня)
**Цель:** Система частиц, эффект факела (огонь + дым + искры)
**Что пишешь:** Particle, ParticleEmitter, ParticleSystem, billboard шейдер, instanced rendering
**Результат:** Факел горит на экране — три эмиттера (огонь additive, дым alpha, искры velocity-aligned)
**Проверяет:** instancing, blending modes, JSON-конфиг эффектов, color/size over lifetime

### Sample 07 — Animation (5-7 дней)
**Цель:** Скелетная анимация, персонаж ходит
**Что пишешь:** AnimationSystem (через ozz), skinning шейдер, кости → матрицы
**Результат:** Анимированный персонаж на экране
**Проверяет:** ozz интеграция, GPU skinning, blend между анимациями

### Sample 08 — Physics (2-3 дня)
**Цель:** Jolt интеграция, raycast по клику мыши
**Что пишешь:** PhysicsWorld, интеграция с InputState
**Результат:** Клик мышью → луч → подсветка объекта под курсором
**Проверяет:** Jolt работает, raycast, связь input → physics

### Sample 09 — Audio (1-2 дня)
**Цель:** Звуки по событиям, фоновая музыка
**Что пишешь:** AudioSystem
**Результат:** Клик → звук, фоновая музыка играет
**Проверяет:** miniaudio интеграция

### Sample 10 — Scene (3-5 дней)
**Цель:** Несколько объектов, иерархия трансформов, простой ECS
**Что пишешь:** Scene, Transform (с parent), EntityId + компоненты
**Результат:** Сцена с несколькими объектами, один вращается вокруг другого, частицы привязаны к объекту
**Проверяет:** управление сущностями, иерархия работает

### Sample 11 — Tactical Grid (5-7 дней)
**Цель:** Первый игровой прототип!
**Что пишешь:** TacticalGrid, TurnManager, простой CombatSystem
**Результат:** Сетка, два юнита, ходят по очереди, могут атаковать, при ударе — частицы
**Проверяет:** ВСЕ системы работают вместе, это вертикальный срез

---

## Примерный таймлайн (полный)

Архив оценки, когда движок ещё предстояло написать. Недели на сэмплы 01–11 вычитаем:
рендер, сцена, анимация и звук уже есть. Срок до играбельной главы теперь — это фреймворк и контент.

```
ENGINE:
Сэмплы 01-03:  ~1-2 недели    → базовый рендеринг работает
Сэмплы 04-06:  ~2-3 недели    → 3D с частицами работает
Сэмплы 07-09:  ~2-3 недели    → анимация, физика, аудио
Сэмплы 10-11:  ~1-2 недели    → сцена + первый игровой прототип
                ─────────────
Движок:         ~7-10 недель

GAME FRAMEWORK:
Сэмплы 12-15:  ~3-4 недели    → все игровые системы работают
Сэмпл 16:      ~1-2 недели    → вертикальный срез (играбельная глава)
                ─────────────
Framework:      ~4-6 недель

ИТОГО до Vertical Slice: ~10-15 недель (2.5-4 месяца)

После этого — контент, полировка, Steam Early Access.
```

---

## Зависимости между классами (что от чего зависит)

```
                    Engine (владеет всем)
                   /  |  \      \      \
              Window  Clock  EventBus  AssetManager
                |                        |
            InputState              загрузчики:
                                   MeshLoader
            Renderer ←────────── TextureLoader
           /    |    \           ShaderLoader
    GpuDevice  Camera  ShaderManager
                        
    PhysicsWorld        AnimationSystem        AudioSystem
         |                    |
      Shapes             Skeleton
      Bodies             AnimClip

    ParticleSystem (использует Renderer для instanced draw,
         |          AssetManager для текстур частиц,
         |          FileSystem для JSON-конфигов эмиттеров)
    ParticleEmitter
         |
      Particle[]

    Scene (содержит сущности)
      └── Entity → Transform + [MeshComponent, PhysicsBody, Animator,
                                 ParticleEmitterComponent, ...]
```

Стрелки означают "использует". Renderer использует GpuDevice, Camera, шейдеры.
AssetManager использует загрузчики. Scene связывает всё через компоненты.

---

## Про тестирование

Сэмплы — это **интеграционные тесты** (ты видишь глазами, работает или нет).

Дополнительно имеет смысл:

1. **Unit-тесты** для математики (vec3, mat4, quat, AABB intersection) — баги тут невидимы, но ломают всё. Используй Catch2 или doctest (header-only).

2. **Unit-тесты для A*** — дай сетку, проверь что путь правильный. Это легко тестировать и критически важно.

3. **Unit-тесты для сериализации** — save → load → compare. Баг в сохранении найдёшь через неделю после того как он случился.

4. **ImGui overlay в каждом сэмпле** — показывай FPS, draw calls, количество сущностей, позицию камеры. Это бесплатный дебаг.

5. **Hot-reload для шейдеров и данных** — FileSystem::watchFile() перезагружает .wgsl и .json без перезапуска. Сэкономит часы.

---

## Процедурная генерация + ML: живой мир за пределами сюжета

### Концепция

Игра имеет два типа контента:
```
HAND-CRAFTED (сюжетный)              GENERATED (фарм, исследование)
├── Сюжетные бои                      ├── Случайные бои при путешествии
├── Ключевые диалоги                  ├── Побочные локации для фарма
├── Уникальные карты                  ├── Случайные NPC с заданиями
└── Полностью контролируемые          ├── Лагеря, руины, деревни
                                      └── Бесконечное разнообразие
```

Игрок идёт по мировой карте между сюжетными точками.
Между ними — процедурный мир: случайные бои, NPC, мини-квесты, торговцы.
Для движка разницы нет — всё загружается из JSON одинаково.

---

### Фаза 1: Процедурная генерация без ML (делать первой)

#### Что генерируем

```
GeneratedEncounter (полный пакет одной случайной локации)
├── TacticalMap        — сетка terrain для боя
├── EnemySpawns        — кто и где стоит
├── EnvironmentConfig  — biome, декорации, освещение, погода
├── NPCSpawns          — торговцы, квестгиверы, раненые путники
├── LootTable          — что можно найти
└── MiniQuest          — опциональное задание (убей босса, защити NPC, собери ресурс)
```

#### Генерация тактической карты (TacticalMapGenerator)

```
TacticalMapGenerator
├── generate(params) → TacticalMapData (JSON-совместимая структура)
│
├── Входные параметры:
│   ├── biome (enum: Forest, Mountain, Swamp, Ruins, Snow, Desert, Village)
│   ├── difficulty (1-10, влияет на сложность terrain + врагов)
│   ├── size (Small: 8×6, Medium: 12×8, Large: 16×10)
│   ├── style (enum: Open, Corridor, Arena, Siege, Ambush)
│   └── seed (int — для воспроизводимости: один seed = одна карта)
│
└── Внутренний pipeline (5 шагов):

Шаг 1: Base Heightmap (Perlin Noise)
├── Генерация elevation через 2D Perlin noise
├── Параметры зависят от biome:
│   Mountain: high octaves, big amplitude → много перепадов
│   Swamp: low amplitude, всё плоское
│   Ruins: средние перепады + искусственные "стены"
└── Результат: float[][] → квантуется в int elevation (0-3)

Шаг 2: Terrain Assignment (правила по biome)
├── Для каждой клетки: elevation + biome → terrain_type
│   Forest:  elevation 0 → ground, 1 → ground+tree, 2 → high_ground, 3 → rock
│   Swamp:   elevation 0 → water, 1 → mud(slow), 2 → ground, 3 → high_ground
│   Ruins:   elevation 0 → ground, 1 → rubble(cover), 2 → wall, 3 → wall
│   Village: elevation 0 → road, 1 → ground, 2 → building(wall), 3 → building
├── Рандомные "фичи" поверх: река (линия water клеток), дорога (линия road)
└── Результат: CellData[][] с terrain_type и elevation

Шаг 3: Tactical Features (то, что делает карту ИНТЕРЕСНОЙ)
├── ChokepointPlacer
│   └── Находит узкие проходы между непроходимым terrain
│       → помечает как "chokepoint" для AI и spawn расстановки
├── FlankingRouteFinder
│   └── Проверяет что до вражеских spawn'ов есть минимум 2 разных пути
│       → если только 1 путь, вырезает проход в terrain
├── CoverDistributor
│   └── Расставляет cover-объекты (камни, деревья, стены) так чтобы:
│       — не было длинных открытых линий без укрытий (>4 клетки)
│       — cover не блокировал все пути
│       — у обеих сторон примерно равный доступ к cover'у
├── HighGroundBalancer
│   └── Проверяет что high ground не даёт абсолютного преимущества одной стороне
│       → если вся высота у одной стороны, добавляет альтернативный подъём
└── Результат: карта с тактическими дилеммами, не просто рандом

Шаг 4: Spawn Placement
├── Player spawns: одна сторона карты, behind cover, near chokepoint
├── Enemy spawns: другая сторона, распределены по зонам:
│   ├── Frontline (melee) — ближе к центру, у chokepoints
│   ├── Backline (ranged) — на high ground или за cover'ом
│   └── Flankers — на flanking routes, в стороне от основной группы
├── Зависит от difficulty:
│   Easy: враги сгруппированы, легко окружить
│   Hard: враги распределены, фланкеры, снайперы на высотах
└── Враги выбираются из EnemyPool по biome + difficulty

Шаг 5: Validation
├── PathValidator: от каждого player spawn до каждого enemy spawn существует путь
├── BalanceValidator: средний path length ≥ 4 (не слишком близко, сразу бой)
├── CoverValidator: cover_count в диапазоне [min, max] для размера карты
├── ChokeValidator: минимум 1 chokepoint на карте
├── FairnessValidator: cover доступен обеим сторонам ± 20%
└── Если не прошла → regenerate с другим seed (max 10 попыток)
```

**Почему 5 шагов, а не один рандом:** простой рандом даёт карты где все враги в углу, нет укрытий, или есть непроходимая стена посередине. Каждый шаг гарантирует конкретное качество: heightmap даёт натуральный рельеф, tactical features дают интересные решения, validation отсеивает мусор.

#### Генерация окружения (EnvironmentGenerator)

```
EnvironmentGenerator
├── generate(biome, seed) → EnvironmentConfig
│
├── EnvironmentConfig:
│   ├── skybox (string — из пула для biome)
│   ├── ambient_light_color, ambient_intensity
│   ├── directional_light_direction, color, intensity
│   ├── fog_color, fog_density (Swamp: густой, Mountain: лёгкий)
│   ├── weather (enum: Clear, Rain, Snow, Fog, Dust)
│   ├── time_of_day (enum: Dawn, Day, Dusk, Night)
│   │   └── Влияет на освещение, настроение, видимость
│   ├── particle_effects[]
│   │   ├── Forest+Rain: rain_particles + puddle_splashes
│   │   ├── Snow: snowflakes + breath_mist
│   │   ├── Ruins: dust_motes + ember_particles
│   │   └── Swamp: fog_wisps + fireflies(night)
│   └── decorations[] → { model, position, rotation, scale }
│       └── Деревья, камни, руины, факелы — рассаживаются по terrain
│           с учётом: не на walkable клетках, не блокируют вид камеры,
│           кластеризация (группы деревьев, а не равномерная сетка)
│
└── Decoration Placement (Poisson Disk Sampling):
    ├── Генерирует точки с минимальным расстоянием друг от друга
    ├── Каждая точка → выбор декорации из biome-пула с весами
    ├── Рандомизация rotation и scale (±20%) для разнообразия
    └── Результат: органично выглядящее окружение, не повторяющийся паттерн
```

#### Генерация врагов (EnemyEncounterGenerator)

```
EnemyEncounterGenerator
├── generate(biome, difficulty, player_party) → EnemySpawns
│
├── EnemyPool (per biome):
│   Forest:  wolves, bandits, forest_spirits, treant(boss)
│   Mountain: goats, eagles, stone_golems, frost_giant(boss)
│   Swamp:   frogs, bog_creatures, poison_snakes, hydra(boss)
│   Ruins:   skeletons, ghosts, cursed_knights, lich(boss)
│
├── Composition Rules (по difficulty):
│   ├── budget = base_budget + difficulty * multiplier
│   ├── Каждый тип врага имеет cost (wolf=1, bandit=2, golem=4, boss=8)
│   ├── Заполняем budget врагами, приоритет — разнообразие:
│   │   Не больше 50% одного типа, минимум 2 типа
│   ├── difficulty 1-3: только basic enemies, 1-3 штуки
│   ├── difficulty 4-6: basic + advanced, 3-5 штук
│   ├── difficulty 7-9: advanced + elite, 4-6 штук
│   └── difficulty 10: elite + boss, 5-7 штук
│
├── Level Scaling:
│   ├── enemy_level = average_player_level + (difficulty - 5)
│   ├── stats = base_stats * (1 + 0.1 * enemy_level)
│   └── abilities: unlock additional abilities at higher levels
│
└── Адаптация к игроку (простая):
    ├── Если у игрока много melee → добавить ranged врагов
    ├── Если у игрока много armor → добавить armor-piercing
    └── Это не ML — просто правила на основе roster composition
```

#### NPC генерация (NPCGenerator)

```
NPCGenerator
├── generate(biome, location_type, story_flags) → NPCSpawn[]
│
├── NPC Archetypes (шаблоны):
│   ├── Trader
│   │   ├── Появляется: 40% шанс на любой локации
│   │   ├── inventory = рандом из biome-специфичного пула
│   │   ├── prices = base * (0.8 + 0.4 * random)  // разные цены у разных торговцев
│   │   └── dialogue: generic_trader + 1-2 biome-специфичных реплики
│   │
│   ├── WoundedTraveler
│   │   ├── Появляется: 20% шанс, чаще при high difficulty
│   │   ├── Просит: лечение (тратит supplies) или escort до следующей точки
│   │   ├── Награда: информация (reveals map), предмет, или joins party (temp)
│   │   └── dialogue: wounded_traveler_template + рандомная backstory
│   │
│   ├── Hermit / Sage
│   │   ├── Появляется: 10% шанс, только Mountain и Ruins
│   │   ├── Даёт: buff на следующий бой, lore, подсказку по сюжету
│   │   └── dialogue: sage_template + biome lore
│   │
│   ├── Deserter / Refugee
│   │   ├── Появляется: 15% шанс, чаще при low morale в мире
│   │   ├── Выбор: принять в караван (+population, -supplies) или отказать
│   │   └── dialogue: refugee_template + рандомная причина бегства
│   │
│   ├── Rival Warband
│   │   ├── Появляется: 10% шанс, difficulty > 5
│   │   ├── Выбор: бой, торговля, или дипломатия (skill check)
│   │   └── dialogue: warband_template + рандомное требование
│   │
│   └── Quest Giver
│       ├── Появляется: 15% шанс
│       ├── Генерирует мини-квест (см. MiniQuestGenerator)
│       └── dialogue: quest_giver_template + quest description
│
├── NPC Personality (рандомная для разнообразия):
│   ├── trait (enum: Friendly, Suspicious, Desperate, Greedy, Mysterious)
│   ├── Влияет на: тон диалога, цены торговца, условия квеста
│   └── Template dialogue адаптируется: suspicious → "Чего надо?",
│       friendly → "Путник! Давно тут не видели людей."
│
├── Dialogue Generation (template-based, не ML):
│   ├── Каждый archetype имеет набор шаблонов:
│   │   "Я {backstory_fragment}. {need_statement}. {offer_statement}."
│   │   backstory_fragments: ["сбежал из {nearby_town}",
│   │                          "уже {days} дней в пути",
│   │                          "раньше был {profession}"]
│   │   nearby_town → берётся из WorldMap.getNearestLocation()
│   │   days → random(3, 30)
│   │   profession → random из пула для biome
│   ├── Это Mad Libs подход — простой, но с хорошими шаблонами
│   │   даёт достаточное разнообразие
│   └── Результат: DialogueTree JSON — грузится обычной DialogueSystem
│
└── Placement Rules:
    ├── NPC стоят на walkable клетках, не в зоне боя
    ├── Trader — у дороги или входа
    ├── Wounded — в стороне, "найденный"
    ├── Sage — на возвышенности или у руин
    └── Не больше 2-3 NPC на локацию (иначе перегруз)
```

#### Мини-квесты (MiniQuestGenerator)

```
MiniQuestGenerator
├── generate(biome, difficulty, active_quests) → MiniQuest
│
├── Quest Templates:
│   ├── HuntBoss
│   │   ├── "В этих {biome_name} бродит {boss_name}. Убей его."
│   │   ├── Спавнит дополнительный бой с боссом на текущей или соседней локации
│   │   ├── Награда: rare_item из loot table босса + gold
│   │   └── Сложность: difficulty + 2
│   │
│   ├── FetchItem
│   │   ├── "Мне нужен {item_name}. Он должен быть в {location_hint}."
│   │   ├── item появляется как loot в ближайших боях (гарантированный drop)
│   │   ├── Награда: gold + trade_discount у этого NPC
│   │   └── Сложность: low
│   │
│   ├── EscortNPC
│   │   ├── "{npc_name} нужно добраться до {target_location}."
│   │   ├── NPC присоединяется как non-combatant, нужно защищать
│   │   ├── Спавнит ambush по дороге (1-2 доп. боя)
│   │   ├── Награда: large_gold + reputation
│   │   └── Сложность: difficulty + 1 (escort всегда сложнее)
│   │
│   ├── DefendLocation
│   │   ├── "{threat} приближается. Помоги защитить {location}."
│   │   ├── Survival бой: waves врагов, нужно продержаться N ходов
│   │   ├── Награда: supplies + warriors join party
│   │   └── Сложность: difficulty + 1
│   │
│   ├── InvestigateRuins
│   │   ├── "Говорят, в {ruin_name} спрятано {treasure_hint}."
│   │   ├── Серия: exploration → trap/puzzle (skill check) → boss fight → treasure
│   │   ├── Награда: unique_item + lore
│   │   └── Сложность: variable
│   │
│   └── ResolveConflict
│       ├── Две NPC-фракции конфликтуют, игрок выбирает сторону
│       ├── Выбор влияет на: кто торгует с тобой, кто враждебен
│       ├── Награда: зависит от выбора (trade_access ИЛИ warriors)
│       └── Сложность: social (no combat) или medium combat
│
├── Selection Rules:
│   ├── Не повторять тип квеста 2 раза подряд
│   ├── EscortNPC только если есть следующая точка на карте
│   ├── InvestigateRuins только в biome Ruins
│   ├── ResolveConflict только если population > 0 (есть караван)
│   └── Max 2 активных мини-квеста одновременно
│
└── Quest → DialogueTree + QuestObjectives (JSON)
    └── Грузится стандартными системами, для движка разницы нет
```

#### Всё вместе: EncounterManager

```
EncounterManager
├── generateEncounter(params) → GeneratedEncounter
│   ├── 1. TacticalMapGenerator.generate(biome, difficulty, size, style, seed)
│   ├── 2. EnvironmentGenerator.generate(biome, seed)
│   ├── 3. EnemyEncounterGenerator.generate(biome, difficulty, player_party)
│   ├── 4. NPCGenerator.generate(biome, location_type, story_flags)
│   ├── 5. MiniQuestGenerator.generate(...) — 15% шанс
│   ├── 6. LootTableGenerator.generate(biome, difficulty)
│   └── 7. Сохраняет всё как JSON → стандартная загрузка движком
│
├── Интеграция с WorldMap:
│   ├── При travel между точками → шанс encounter (30-50%)
│   ├── biome определяется участком карты
│   ├── difficulty масштабируется от центра мира к краям
│   └── seed = hash(world_position + day_count) → одна и та же локация
│       при повторном посещении (до смены дня)
│
├── Caching:
│   ├── Сгенерированный encounter сохраняется на диск (generated_cache/)
│   ├── При повторном посещении — загрузка из кэша
│   └── Кэш чистится при начале новой главы или по размеру
│
└── Debug Tools (ImGui):
    ├── "Generate Random Encounter" → мгновенный просмотр
    ├── Ползунки: biome, difficulty, size, style
    ├── Visualize: chokepoints, flanking routes, threat zones
    ├── "Regenerate" кнопка (новый seed)
    └── "Export JSON" → сохранить удачную карту как hand-crafted
```

**"Export JSON" — секретная фича.** Генератор создаёт карту, ты играешь на ней, нравится → экспорт → теперь это hand-crafted карта. Процедурный генератор становится **инструментом дизайнера**, а не заменой.

---

### Фаза 2: ML-улучшение генерации (делать после 50+ hand-crafted карт)

#### Зачем ML поверх PCG

PCG (Фаза 1) генерирует **валидные** карты. ML генерирует **интересные** карты.

Разница:
```
PCG-карта: terrain валиден, пути есть, cover расставлен по правилам.
           Но может быть скучно — "ещё одна карта с камнями по бокам".

ML-карта:  выучила паттерны из твоих лучших hand-crafted карт.
           "Узкий мост через пропасть с башнями по бокам" —
           такое правилами не опишешь, но модель видела похожее в данных.
```

#### Данные для обучения

```
TrainingData:
├── Источник: твои hand-crafted карты (50-100 штук минимум)
├── Формат каждого примера:
│   ├── terrain_grid: int[H][W]     — тип terrain (0-7) для каждой клетки
│   ├── elevation_grid: int[H][W]   — высота (0-3)
│   ├── spawn_grid: int[H][W]       — 0=пусто, 1=player_spawn, 2=enemy_melee,
│   │                                  3=enemy_ranged, 4=enemy_flank, 5=npc
│   ├── metadata: { biome, difficulty, style, size }
│   └── quality_score: float (0-1)  — твоя субъективная оценка карты
│       ├── 1.0 = "одна из лучших, тактически глубокая"
│       ├── 0.7 = "хорошая, рабочая"
│       ├── 0.4 = "нормальная, ничего особенного"
│       └── 0.0 = "скучная, плоская, неинтересная"
│
├── Аугментация (увеличение датасета):
│   ├── Поворот на 90°/180°/270° (×4)
│   ├── Отражение по горизонтали/вертикали (×2)
│   ├── Swap player/enemy spawns (×2)
│   └── 100 карт → 1600 примеров после аугментации
│
└── Дополнительные данные (позже):
    ├── Replay данные: как игрок ходил на этой карте
    ├── Engagement метрики: сколько ходов длился бой, использовал ли фланги
    └── Win/loss rate → карта слишком лёгкая/сложная?
```

#### Архитектура модели

```
Подход 1: Conditional VAE (рекомендую для старта)
├── Encoder: terrain_grid + elevation_grid + spawn_grid → latent_vector (32-64 dim)
├── Decoder: latent_vector + condition (biome, difficulty, size) → grids
├── Размер модели: ~500K-2M параметров (МАЛЕНЬКАЯ, inference ~5ms на CPU)
├── Обучение: 1-2 часа на одной GPU
├── Плюсы: быстрый inference, контроль через condition, интерполяция между картами
└── Минусы: может генерировать "размытые" карты → нужен post-processing

Подход 2: Small Transformer (если VAE недостаточно)
├── Авторегрессивная генерация: клетка за клеткой, строка за строкой
├── Input: предыдущие клетки + condition (biome, difficulty)
├── Размер: 2-5M параметров
├── Обучение: 2-4 часа
├── Плюсы: более чёткие структуры, лучше учит паттерны
└── Минусы: медленнее inference (~50-100ms), но для loading screen — нормально

Подход 3: Diffusion на сетке (экспериментальный)
├── Как image diffusion, но на дискретной сетке
├── Noise → denoise → карта
├── Плюсы: лучшее качество, state-of-the-art для генерации
└── Минусы: самый сложный в реализации, медленный inference
```

**Рекомендация: начни с Conditional VAE.** Модель крошечная, inference мгновенный, можно запускать в рантайме без GPU. Если качество не устроит — перейди на Transformer.

#### Pipeline обучения

```
Шаг 1: Подготовка данных
├── Конвертация hand-crafted JSON карт → тензоры
├── Нормализация: terrain_type → one-hot, elevation → float [0,1]
├── Split: 80% train, 20% validation
└── Инструменты: Python + PyTorch

Шаг 2: Обучение VAE
├── Loss = reconstruction_loss + KL_divergence + quality_weighted_loss
│   └── quality_weighted: карты с score=1.0 имеют больший вес
│       → модель учится генерировать "хорошие" карты, не средние
├── Condition: biome (one-hot) + difficulty (float) + size (int×int)
│   └── Конкатенируется с latent vector перед decoder
├── Epochs: 200-500 (датасет маленький, быстро)
└── Валидация: сгенерировать 100 карт, прогнать через Validator из Фазы 1
    → % валидных карт должен быть > 80%

Шаг 3: Post-processing (критически важен)
├── ML-модель генерирует "сырую" карту → нужна доработка:
│   ├── SnapToValid: округление float → discrete terrain types
│   ├── ConnectivityFix: если путь не существует → прорубить проход
│   ├── SpawnFix: если spawns на непроходимой клетке → сдвинуть
│   ├── TacticalFeaturePass: тот же Шаг 3 из PCG (chokepoints, cover)
│   └── Validation: тот же Шаг 5 из PCG (отбраковка невалидных)
└── ML генерирует "скелет" карты, PCG правила доводят до playable

Шаг 4: Экспорт модели для C++
├── PyTorch → ONNX → загрузка через ONNX Runtime (C++ API)
│   └── ONNX Runtime: ~20MB бинарь, CPU inference, кросс-платформенный
├── Или: PyTorch → TorchScript → LibTorch (C++ API)
│   └── LibTorch: тяжелее (~100MB+), но нативный PyTorch
├── Или: для совсем маленькой VAE — экспорт весов в raw floats
│   └── Написать inference вручную на C++ (~200 строк для VAE)
│       Нет зависимостей, полный контроль, максимальная скорость
└── Рекомендация: ONNX Runtime — баланс простоты и гибкости
```

#### ML для NPC и квестов

```
NPC Dialogue Enhancement (после базовой template системы):

Подход: Fine-tuned маленький LLM для генерации реплик
├── Модель: Phi-3-mini (3.8B) или TinyLlama (1.1B) + LoRA
├── Обучение на: твои hand-crafted диалоги как примеры стиля
├── Input prompt:
│   "NPC: wounded_traveler, trait: suspicious, biome: swamp,
│    backstory: бежал из деревни, needs: healing.
│    Generate 3-4 lines of dialogue with 2 response options."
├── Output: JSON с DialogueTree структурой
│
├── Когда генерировать: OFFLINE, не в рантайме
│   ├── Генерируешь пул из 200-300 диалогов per archetype
│   ├── Ручная фильтрация: убираешь бред, правишь стиль
│   ├── Кладёшь в билд как обычные JSON
│   └── Для игрока — "уникальные" NPC, для тебя — минимум ручной работы
│
├── Почему не в рантайме:
│   ├── 1.1B модель = ~2GB RAM + 1-5 секунд inference
│   ├── Качество непредсказуемо без фильтрации
│   ├── Тон может не совпадать с игрой
│   └── Игроку всё равно когда текст сгенерирован
│
└── Итого: ML генерирует контент для NPC OFFLINE,
    ты фильтруешь, результат грузится как обычные данные

Quest Generation Enhancement:
├── Аналогично: LLM генерирует описания и сюжетные зацепки для шаблонов
├── "Сгенерируй 50 причин почему NPC ранен" → пул backstory_fragments
├── "Сгенерируй 50 описаний того что можно найти в руинах" → пул treasure_hints
├── Всё offline, отфильтровано, в JSON
└── Шаблонная система (Mad Libs) + ML-сгенерированные фрагменты
    = бесконечное разнообразие с контролируемым качеством
```

#### ML для оценки качества карт (самое ценное применение)

```
MapQualityPredictor
├── Модель: простая CNN или MLP
├── Input: terrain_grid + elevation_grid + spawn_grid
├── Output: quality_score (float 0-1)
├── Обучение на: твои оценки hand-crafted карт
│
├── Использование:
│   ├── PCG генерирует карту → MapQualityPredictor оценивает
│   ├── score < 0.5 → отбрасываем, генерируем новую
│   ├── score > 0.7 → принимаем
│   └── Результат: PCG + ML-фильтр = только хорошие карты
│
├── Это ПРОЩЕ чем генеративная модель:
│   ├── Классификация проще генерации
│   ├── Модель крошечная (~100K параметров)
│   ├── Inference ~1ms
│   └── Можно запускать в рантайме без проблем
│
└── Дополнительно: обучи на player data
    ├── Карты где игрок провёл больше ходов = более engaging
    ├── Карты где игрок использовал разные тактики = более интересные
    ├── Карты где win rate ~50% = хорошо сбалансированные
    └── Со временем модель учится предсказывать "fun", а не только "valid"
```

**MapQualityPredictor — killer feature.** Это самое полезное ML-применение во всей системе. Генерировать карты может и PCG, а вот отличить скучную карту от интересной — для этого нужна модель. И она крошечная, быстрая, и обучается на 100 примерах.

---

### Фаза 3: Runtime ML (опционально, после релиза)

```
Adaptive Difficulty через ML:
├── Модель следит за игроком:
│   ├── win_rate за последние 10 боёв
│   ├── average_turns_to_win (быстро = слишком легко)
│   ├── unit_deaths_per_battle
│   ├── abilities_used_variety (использует ли разные тактики)
│   └── retreat_rate (часто сбегает = слишком сложно)
│
├── Модель предсказывает optimal_difficulty для следующего боя
│   ├── Простая: linear regression на 5 фичах
│   ├── Или: небольшая neural net (3 слоя, 50 параметров)
│   └── Подстраивает: enemy_count, enemy_level, terrain_complexity
│
└── Результат: игра плавно адаптируется к уровню игрока
    без явных "Easy/Normal/Hard" настроек

Procedural + ML Hybrid Pipeline (финальный вид):
┌─────────────────────────────────────────────┐
│ 1. PCG генерирует карту (мгновенно)         │
│ 2. ML Quality Predictor оценивает (1ms)     │
│    → плохая? → regenerate (goto 1)          │
│ 3. ML VAE "улучшает" terrain (5ms)          │
│    → добавляет интересные паттерны          │
│ 4. PCG Tactical Features доводят (мгновенно)│
│    → chokepoints, cover, validation         │
│ 5. Adaptive Difficulty подбирает врагов     │
│ 6. Template + ML-pool генерируют NPC        │
│ 7. Export → JSON → движок грузит как обычно │
└─────────────────────────────────────────────┘
Общее время: < 100ms → можно в рантайме при loading screen
```

---

### Интеграция в структуру проекта

```
game/
├── include/game/
│   ├── procgen/
│   │   ├── TacticalMapGenerator.h
│   │   ├── EnvironmentGenerator.h
│   │   ├── EnemyEncounterGenerator.h
│   │   ├── NPCGenerator.h
│   │   ├── MiniQuestGenerator.h
│   │   ├── EncounterManager.h
│   │   └── MapQualityPredictor.h    // ML (Фаза 2)
│   └── ...
├── assets/
│   ├── data/
│   │   ├── procgen/
│   │   │   ├── biome_rules.json      // правила terrain per biome
│   │   │   ├── enemy_pools.json      // пулы врагов per biome
│   │   │   ├── npc_templates.json    // шаблоны NPC с фрагментами
│   │   │   ├── quest_templates.json  // шаблоны мини-квестов
│   │   │   ├── decoration_pools.json // пулы декораций per biome
│   │   │   └── loot_tables.json      // таблицы лута
│   │   └── ml_models/                // Фаза 2
│   │       ├── map_quality.onnx      // ~100KB, оценка качества
│   │       └── map_generator.onnx    // ~2MB, VAE генератор
│   └── ...
│
└── tools/
    ├── ml_training/                  // Python, отдельно от C++ движка
    │   ├── train_quality_predictor.py
    │   ├── train_map_vae.py
    │   ├── generate_npc_dialogues.py // LLM генерация пула диалогов
    │   ├── export_onnx.py
    │   └── data/
    │       ├── rated_maps/           // hand-crafted карты с quality_score
    │       └── generated_dialogues/  // сгенерированные и отфильтрованные
    └── ...
```

---

### Таймлайн процедурной генерации

```
Фаза 1 (PCG, без ML):
├── TacticalMapGenerator:     ~2 недели
├── EnvironmentGenerator:     ~1 неделя
├── EnemyEncounterGenerator:  ~3-4 дня
├── NPCGenerator + templates: ~1 неделя
├── MiniQuestGenerator:       ~1 неделя
├── EncounterManager + debug: ~3-4 дня
└── Итого: ~5-6 недель (после Vertical Slice)

Фаза 2 (ML enhancement):
├── Сбор данных + оценка карт:    ~1 неделя
├── MapQualityPredictor:           ~1 неделя (обучение + интеграция ONNX)
├── Conditional VAE:               ~2 недели (обучение + post-processing)
├── LLM генерация NPC пулов:      ~1 неделя (генерация + фильтрация)
└── Итого: ~5 недель (параллельно с контентом)

Фаза 3 (Runtime ML):
├── Adaptive difficulty:           ~1 неделя
└── После релиза, на основе player data
```
