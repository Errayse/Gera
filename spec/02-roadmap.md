# Спецификация 02: Поэтапный план реализации (Roadmap) Gera

Актуализировано: **23 декабря 2026** (после стратегического разворота на собственный AAA-движок с нуля без Bevy).  
Принцип разработки: каждый этап заканчивается **работающим, проверяемым артефактом** с автоматическими тестами и бенчмарками (DoD).

---

## Этапы 1–4. Фундамент AI-native стека *(ЗАВЕРШЕНЫ — 21–22.12.2026)*
- **Этап 1:** Исследование, аудит окружения, первичная архитектура (`research/01–02`, `spec/01–02`).
- **Этап 2:** Cargo workspace, `gera-schema` (JSON Schema Draft 2020-12, валидатор, парсер селекторов), `gera-cli`, эталонные примеры.
- **Этап 3:** `gera-core` (детерминированный рантайм, `FixedClock`, `WorldRng`, `SemanticRegistry`, механики, чекпоинты), `gera-scene` (AABB-размещение, префабы, патчи), `gera run`.
- **Этап 4:** `gera-inspect` (delta-first инспекция, Spatial Contact Graph, JSON-RPC 2.0), `gera-headless` (wgpu 30 + Lavapipe offscreen PNG + quad view), `gera-test` (`.test.json`, schedule randomization, Golden PNG SSIM/PSNR).

---

## Этап 5. Собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`) и `gera bench` *(ЗАВЕРШЁН ✅ — 23.12.2026)*

### Выполненные задачи
1. Зафиксирована архитектура AAA-движка с нуля (`research/06-from-scratch-aaa-architecture.md`, `research/07-phase5-native-ecs-and-jobs.md`, `spec/01-architecture.md`).
2. Реализованы 3 крейта собственного ядра (`unsafe_code = "forbid"`):
   - **`crates/gera-math`**: тонкая обёртка над `glam` (`Vec2`, `Vec3`, `Vec4`, `DVec3`, `Quat`, `Mat4`, `look_at_rh`, `perspective_rh`), 64-битные координаты `WorldPos(DVec3)`, `Transform`, `Aabb`, `Ray`, `Frustum`.
   - **`crates/gera-jobs`** (**0 внешних зависимостей**): lock-free chunk work-stealing `JobPool` с режимами `JobMode::Parallel(n)` и `JobMode::DeterministicSingleThread`, `parallel_for_chunks`, `parallel_map_chunks`.
   - **`crates/gera-ecs`** (**0 внешних зависимостей**): поколенческий `Entity` / `EntityId`, плотные SoA-колонки `SparseSet<T>` с O(1) SIMD fast-path (`is_identity_order`), `TagSet`, `Resources`, отложенный FIFO `CommandBuffer`, стадийный DAG `Schedule` (`PreUpdate` → `FixedUpdate` → `Update` → `PostUpdate`) с `ScheduleMode::Deterministic` и `ScheduleMode::Randomized(seed)`.
3. Полностью вырезан Bevy из всего workspace: удалён `bevy_adapter.rs`, `gera-core` переведён на `gera-ecs` + `gera-jobs` + `gera-math`, `gera-headless` переведён на `gera-math`, в `Cargo.lock` ровно **0** крейтов `bevy_*`.
4. В `gera-cli` добавлена подкоманда **`gera bench`** (JSON-профилировщик), зафиксированы честные замеры **ДО (Bevy 0.20.1) vs ПОСЛЕ (Gera v2)**.

### Критерии готовности (DoD) — выполнены ✅
- `grep -c 'name = "bevy_' Cargo.lock` == **`0`** (всего 153 пакета против 221).
- `cargo test --workspace` (43 теста зелёные) и `cargo clippy --workspace --all-targets -- -D warnings` (0 предупреждений).
- `gera bench` подтвердил ускорение iter_mut 100k до **159.23 мкс/тик (628M/с, 1.52×)**, despawn в **4.07×**, полного тика `GeraApp` в **2.03×**, снижение peak RAM на **29.6%** и release-бинарника на **27.1%**.
- `gera render --view quad` продолжает генерировать валидный 4-view PNG через wgpu 30 / Lavapipe.

---

## Этап 6. GPU-Driven AAA рендер (`gera-render`) *(ЗАВЕРШЁН ✅ — 23.12.2026)*

### Выполненные задачи
1. Зафиксировано инженерное исследование GPU-driven архитектуры поверх `wgpu 30` (`research/08-phase6-gpu-driven-render.md`): сравнение classic per-entity vs GPU-driven indirect + meshlets + CSM + PBR, а также гарантии 100% паритета hardware Vulkan ↔ Mesa Lavapipe.
2. Реализован крейт **`crates/gera-render`** (`unsafe_code = "forbid"`):
   - Декларативный `RenderGraph` (`src/graph.rs`) с топологической валидацией и JSON-сводкой `RenderGraphSummary`.
   - Вершинный формат `PbrVertex` (48 байт), 5 процедурных примитивов (`unit_cube`, `unit_sphere`, `unit_cylinder`, `unit_plane`, `unit_capsule`) и **meshlet-кластеризатор** `build_meshlets` (64v/126t, bounding sphere + normal cone culling, `src/meshlet.rs`).
   - **Cascaded Shadow Maps (CSM)** по схеме PSSM (`λ = 0.75`, 1..=4 каскада, по умолчанию 3) с texel snapping (`src/csm.rs`).
   - Выровненные `#[repr(C)]` GPU-структуры (`src/gpu_types.rs`) и 4 WGSL-шейдера: `cull.wgsl` (GPU compute frustum + Hi-Z culling → `DrawIndexedIndirectArgs`), `hiz.wgsl` (2×2 max Hi-Z пирамида), `shadow.wgsl` (CSM Depth32Float 2D array), `pbr.wgsl` (Cook-Torrance PBR + 3×3 PCF CSM + ACES Filmic).
3. `gera-headless` переведён на `GeraRenderer` со 100% обратной совместимостью API и опциональной GPU-телеметрией `render_stats` в `PanelManifest`.
4. В `gera bench` добавлена секция `render_gpu_driven` (10 000 инстансов, 320×240, PBR + CSM 3 каскада + GPU frustum culling + Hi-Z).

### Критерии готовности (DoD) — выполнены ✅
- Сцена с **10 000 инстансами** рендерится GPU-driven путём за **5 `draw_indexed_indirect` вызовов** (9 065 отсечено GPU compute frustum culling, 935 видимых, 26 meshlets, 3 CSM-каскада, 9 Hi-Z мип-уровней, `439.78 мс` на CPU Lavapipe).
- Побитовый детерминизм подтверждён тестом `headless_render_is_bitwise_deterministic`.
- `grep -c 'name = "bevy_' Cargo.lock` == **`0`** (154 пакета в `Cargo.lock`).
- `cargo test --workspace` (**49 тестов зелёные**) и `cargo clippy --workspace --all-targets -- -D warnings` (**0 предупреждений**).
- `gera render examples/minimal_scene.json --view quad` генерирует валидный 800×600 RGBA PNG через `gera-render` + Lavapipe.

---

## Этап 7. Детерминированная SoA-физика (`gera-physics`) и стриминг мира (`gera-stream`) *(ЗАВЕРШЁН ✅ — 24.12.2026)*

### Выполненные задачи
1. Зафиксировано инженерное исследование архитектуры подшаговой SoA XPBD-физики, параллельного DAG-планировщика волн и стриминга мира (`research/09-phase7-deterministic-xpbd-physics-and-streaming.md`).
2. Реализован крейт **`crates/gera-physics`** (`unsafe_code = "forbid"`, 0 Bevy):
   - Непрерывное SoA-хранилище `BodySoA` (`Static`, `Dynamic`, `Kinematic`, сенсоры, слои/маски коллизий, `user_id: u64`).
   - Гибридный детерминированный Broadphase (`src/broadphase.rs`): `BroadphaseMode::{SpatialHash, Bvh, Auto}` — оба бэкенда выдают канонически отсортированные дедуплицированные пары `(a, b)` с `a < b`.
   - Полный аналитический Narrowphase (`src/narrowphase.rs`) для всех 16 комбинаций `Aabb`, `Sphere`, `Capsule`, `Obb` (15-осевой SAT для OBB–OBB/AABB–OBB, ближайшие точки отрезков/боксов для Capsule) + аналитический `raycast`.
   - Подшаговый XPBD-решатель (`src/solver.rs`): 4 подшага на 60 Гц, параллельное обновление AABB и параллельный narrowphase через `gera-jobs` в каноническом порядке, позиционный XPBD-проход, восстановление скоростей, реституция с порогом покоя и кулоново трение, плюс `contacts()`, `near_pairs(radius)`, `query_aabb()`, `state_hash()` (FNV-1a с нормализацией `-0.0` → `+0.0`).
3. Расширен **`crates/gera-ecs`** параллельным детерминированным DAG-исполнителем волн (`src/schedule.rs`): `SystemAccess` (Read/Write/Exclusive conflict detection), `ExecutionWave`, `Schedule::build_waves()`, `add_parallel_system()` и `Schedule::run_parallel(world, pool)` с применением `CommandBuffer` строго в каноническом порядке индексов.
4. Реализован крейт **`crates/gera-stream`** (`unsafe_code = "forbid"`, 0 Bevy): 64-битный `WorldPos` + Floating Origin (`OriginShift`), гистерезис (`unload_radius > load_radius`), LOD-кольца (`Full`, `Medium`, `Impostor`), детерминированный бюджет кадра (`max_loads_per_tick` / `max_unloads_per_tick`), `MemoryChunkStore`, `ProceduralChunkProvider` и JSON-сводка `StreamSummary`.
5. Интеграция в `gera-core`, `gera-inspect`, `gera-test` и `gera-cli`: `PhysicsWorld` в `NativeEcsRuntime`, рабочие триггеры `TriggerSpec::OnContact` / `TriggerSpec::OnNear` с событиями `physics.contact` / `physics.near`, `GeraApp::contacts()`, поле `physics_contacts` в `SpatialLintReport`, сквозные интеграционные тесты в `gera-test` и секции `physics_1000_bodies` + `world_streaming` в `gera bench`.

### Критерии готовности (DoD) — выполнены ✅
- **1 000 твёрдых тел на 60 Гц (4 XPBD-подшага/тик)**: `1.36 мс/тик` (`SpatialHash`), `2.49 мс/тик` (`Bvh`), `1.91 мс/тик` (`Parallel(4)`), в среднем `372.92` контактов/тик — **побитовый детерминизм подтверждён** (`0x6ccf3651e8590cf1` идентичен для SingleThread SpatialHash, BVH и Parallel(4)).
- **Стриминг мира на 100+ км**: `4.51 мкс/тик`, `8` сдвигов Floating Origin, `max_local_coord = 472.0 м`, `roundtrip_error = 0.0 м`.
- `OnContact` и `OnNear` работают сквозным образом в `gera test` (включая `--randomize-schedule`) и `Spatial Contact Graph`.
- `grep -c 'name = "bevy_' Cargo.lock` == **`0`** (156 пакетов в `Cargo.lock`).
- `cargo test --workspace` (**62 теста зелёные**) и `cargo clippy --workspace --all-targets -- -D warnings` (**0 предупреждений**).

---

## Этап 8. Интеграция Sculta (`gera-sculta`) и процедурное аудио (`gera-audio`)

### Задачи
1. Внешний CLI/MCP-мост к Sculta (без GPL-линковки) с SHA-256 кэшем `.glb` и загрузкой glTF/GLB-мешей в рендер.
2. Базовый аудио-движок (`gera-audio`) с декларативными SFX/шинами и headless-режимом без аудиоустройства.

### Статус: ✅ ЗАВЕРШЁН (24.12.2026)

- Реализован крейт **`crates/gera-sculta`**: внешний CLI-мост к `sculta` (поиск бинарника: явный путь → `GERA_SCULTA_BIN` → `PATH` → `/home/box/.local/bin/sculta`; запуск `sculta eval --scene --strict --json --out <glb>` с опциями `dialect`, `unit`, `pivot`, `strict`, `smooth`, `critique`, `scene`, `final_part_only`, preview `--render/--view`), **без линковки `sculta-core`** (граница лицензий — граница процессов). Детерминированный content-addressed кэш на собственной safe-Rust реализации SHA-256: `.gera-cache/sculta/<sha256>.glb` + `<sha256>.json`. Поддержаны инлайн-скрипт, файл `.sculta` и готовый `.glb`. Zero-unsafe GLB 2.0 декодер: позиции, нормали (автогенерация smooth/flat), UV, индексы u8/u16/u32, PBR-материалы, иерархия узлов (TRS/matrix, зеркальный winding), локальный AABB.
- Реализован крейт **`crates/gera-audio`**: headless (0 аудиоустройств) детерминированный SoA voice pool; рецепты SFX (Sine/Triangle/Saw/Square/White/Pink, ADSR, pitch sweep, FM, biquad LP/HP/BP); шины Master/Sfx/Music/Ambient/Voice + пользовательские с gain, mute, sidechain ducking и tanh-лимитером; 3D inverse/linear rolloff + equal-power панорама; WAV 16-bit экспорт и `AudioInspection`.
- Интеграция: `gera-schema` (поля `script`/`options` у Sculta-меша, секция `audio`, действие `PlaySfx`, ассерты `sculta_model_loaded`, `audio_event_fired`, `audio_bus_peak_above`, `audio_no_clipping`; обновлены `schemas/scene.schema.json` и `schemas/test.schema.json`), `gera-scene` (реальный AABB из GLB), `gera-render` (динамические меши в мега-буфере + meshlets 64v/126t), `gera-headless` (подмеши с PBR), `gera-core` (система `audio_tick` синхронно с FixedUpdate, `PlaySfx`, аудио в чекпоинтах), `gera-inspect`/`gera-cli` (`gera inspect --audio`, `gera audio --wav`), `gera bench` (секции `sculta_assets`, `audio`).
- Эталонный пример: `examples/sculta_audio_demo/` (башня из `tower.sculta`, хижина из готового `hut.glb`, кристалл из инлайн-скрипта, процедурный звук wind/bell/thud).

### Критерии готовности (DoD) — выполнены ✅
- Декларативная 3D-сцена со Sculta-моделью рендерится в `gera render --view quad`: `800x600`, PNG 20 414 байт, два прогона побитово идентичны (SHA-256 `0fd20491125778a85e9bd9f65b95750f3b5d11db2f0bff9b04c48012e3259023`), 9/9 инстансов видимы, 8 indirect draw calls, 42 meshlets.
- `gera test examples/sculta_audio_demo/scene.test.json` — **PASS** (10/10 ассертов: 3 Sculta/GLB-модели, контакт ящика с землёй, события `wind`/`bell`/`thud`, пик master −0.14 dBFS, без клиппинга).
- `cargo test --workspace` — **88 тестов зелёные**; `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**.
- Бенчмарки: холодный `sculta eval` 207.28 мс, кэш-хит 0.259 мс (≈799×), GLB decode 59.9 мкс, meshletize 19.9 мкс; аудио 0.504 мс/тик при 48 кГц (≈33× realtime), побитовый детерминизм PCM.

---

## Этап 9. Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`)

### Задачи
1. Собственный лёгкий транспорт и детерминированная state-sync / rollback-синхронизация (1 сервер + N клиентов + in-memory транспорт для автотестов с эмуляцией latency/loss).
2. Тонкий MCP-сервер `gera-mcp` (fused 1-turn `step + observe + render`) и 2 эталонных мини-проекта-бенчмарка для ИИ-агентов.

### Критерии готовности (DoD)
- `gera test --net-clients 2` подтверждает синхронизацию состояния в заданном бюджете тиков; ИИ-агент собирает и тестирует игру целиком через `gera`.
