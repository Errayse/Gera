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

## Этап 7. Детерминированная SoA-физика (`gera-physics`) и стриминг мира (`gera-stream`)

### Задачи
1. Собственный детерминированный SoA XPBD-решатель (твёрдые тела, коллизии AABB/Sphere/Capsule/OBB, трение, реституция) + BVH/Spatial-Hash broadphase.
2. Интеграция контактов физики в триггеры `OnContact` / `OnNear` и `Spatial Contact Graph`.
3. Параллельный детерминированный исполнитель DAG-расписания и чанковый стриминг мира (`gera-stream`).

### Критерии готовности (DoD)
- Побитово детерминированная симуляция 1 000+ физических тел на 60 Гц; `OnContact` и `OnNear` работают в `gera test`.

---

## Этап 8. Интеграция Sculta (`gera-sculta`) и процедурное аудио (`gera-audio`)

### Задачи
1. Внешний CLI/MCP-мост к Sculta (без GPL-линковки) с SHA-256 кэшем `.glb` и загрузкой glTF/GLB-мешей в рендер.
2. Базовый аудио-движок (`gera-audio`) с декларативными SFX/шинами и headless-режимом без аудиоустройства.

### Критерии готовности (DoD)
- Декларативная 3D-сцена со Sculta-моделью рендерится в `gera render --view quad` и проходит `gera test`.

---

## Этап 9. Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`)

### Задачи
1. Собственный лёгкий транспорт и детерминированная state-sync / rollback-синхронизация (1 сервер + N клиентов + in-memory транспорт для автотестов с эмуляцией latency/loss).
2. Тонкий MCP-сервер `gera-mcp` (fused 1-turn `step + observe + render`) и 2 эталонных мини-проекта-бенчмарка для ИИ-агентов.

### Критерии готовности (DoD)
- `gera test --net-clients 2` подтверждает синхронизацию состояния в заданном бюджете тиков; ИИ-агент собирает и тестирует игру целиком через `gera`.
