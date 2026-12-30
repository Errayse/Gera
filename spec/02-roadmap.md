# Спецификация 02: Поэтапный план реализации (Roadmap) Gera

Актуализировано: **25 декабря 2026** (после стратегического разворота на собственный AAA-движок с нуля без Bevy).  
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

## Этап 9. Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`) *(ЗАВЕРШЁН ✅ — 25.12.2026)*

### Выполненные задачи
1. Зафиксировано предпроектное исследование (`research/11-phase9-deterministic-netcode-and-mcp.md`): server-authoritative state-sync + client-side prediction + rollback/reconciliation ring buffer, побитовая дельта-компрессия относительно acked baseline, chunk-based interest management, и спецификация MCP `2025-06-18` / `2025-11-25` с fused 1-turn `gera_step_observe_render`.
2. Реализован крейт **`crates/gera-net`** (`unsafe_code = "forbid"`):
   - Побитовый сериализатор `BitWriter`/`BitReader`, квантование координат (22 бит), углов (16 бит) и скоростей (18 бит), 96-битный `PacketHeader` (`tick`, `seq`, `ack`, `ack_bits`), дельта-снапшоты относительно подтверждённого клиентом `baseline_tick` с метриками `DeltaStats`.
   - Транспортный слой `NetTransport`: детерминированный `SimulatedNetwork`/`InMemoryTransport` на `rand_chacha::ChaCha8Rng` (latency, jitter, loss, duplication, reordering) и неблокирующий `UdpTransport` на `std::net::UdpSocket` (0 async-рантаймов).
   - Авторитативный `NetServer` (per-client acked baseline + chunk-based `InterestManager` + `world_state_hash`), `NetClient` (input buffer, client-side prediction, кольцевой буфер чекпоинтов для rollback/reconciliation, `SnapshotInterpolator`) и высокоуровневый прогон `run_net_simulation` → `NetSimReport`.
3. Реализован крейт **`crates/gera-mcp`** (`unsafe_code = "forbid"`):
   - JSON-RPC 2.0 MCP-сервер поверх newline-delimited stdio (`initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`, коды ошибок `-32700..-32603`).
   - Именованные сессии мира (`session_id`) и 7 инструментов с автогенерируемыми JSON-схемами `schemars`: `gera_validate`, `gera_load_scene`, **`gera_step_observe_render`** (fused 1-turn), `gera_inspect`, `gera_test`, `gera_net_sim`, `gera_bench`.
4. Интеграция в `gera-test` и `gera-cli`: `gera test --net-clients <N>` (плюс `--net-latency-ticks`, `--net-loss-pct`, `--net-budget-ticks` и `net_report` в JSON), подкоманда `gera mcp`, секция `net_multiplayer` (и флаг `--net`) в `gera bench`.
5. Созданы 2 эталонных мини-проекта-бенчмарка для ИИ-агентов: `examples/bench_coop_arena/` (мультиплеер + контакты + аудио, `--net-clients 2`) и `examples/bench_physics_tower/` (физика столкновений + headless PNG + fused MCP `gera_step_observe_render`).

### Критерии готовности (DoD) — выполнены ✅
- `gera test examples/bench_coop_arena/scene.test.json --net-clients 2` — **PASS** (10/10 ассертов, `converged=true`, `ticks_to_converge=0`, `rollbacks=4`, сжатие `3.19×`, `server_hash=0xb6931664ae4e6193`); при `--net-latency-ticks 3 --net-loss-pct 10` — также **PASS** (`ticks_to_converge=1`, идентичный `server_hash=0xb6931664ae4e6193`).
- `gera test examples/bench_physics_tower/scene.test.json` — **PASS** (6/6 ассертов), `gera render` генерирует валидный 800×600 PNG, smoke-тест `gera mcp` проходит полный цикл JSON-RPC включая `gera_step_observe_render` с `render: true` (320×240 PNG, `checksum_fnv1a=0xcd9c5ac5ff013006`).
- Release-бенчмарк `gera bench` (`net_multiplayer`): **98 553 дельта-снапшотов/с** (`10.15 мкс`/снапшот для 100 сущностей / 10 движущихся, сжатие **19.93×**), **92.66 байт/тик/клиент** (1 сервер + 4 клиента при latency 3, jitter 1, loss 5%, reorder 2%, `sim_converged=true`).
- `grep -c 'name = "bevy_' Cargo.lock` == **`0`** (160 пакетов в `Cargo.lock`, release-бинарник `16.49 МБ`).
- `cargo test --workspace` — **98 тестов зелёные**; `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**.


## Этап 10. Zero-copy GPU-ready конвейер ассетов `".gpk`" v1 (`gera-assets`) *(ЗАВЕРШЁН ✅ — 25.12.2026)*

### Выполненные задачи
1. Предпроектное исследование `research/12-phase10-zero-copy-assets-gpk.md`: `rkyv 0.8` + `memmap2` vs FlatBuffers / Cap'n Proto vs собственный 64-байтово выровненный POD-формат `".gpk`" v1 на `bytemuck`; выбран `".gpk`" v1 (0 новых зависимостей, 0 `unsafe`, встроенный JSON-манифест).
2. Крейт `crates/gera-assets`: `AlignedBuffer` (safe-Rust, выравнивание 64 байта, `bytemuck::try_cast_slice`), `GpkHeader` (80 Б) и `GpkTocEntry` (144 Б), `AssetId` (FNV-1a 64), `AssetKind` (`Scene`, `Mesh`, `Material`, `AudioRecipe`, `ChunkData`, `RawBlob`), встроенный `PackManifest`.
3. Детерминированный компилятор `GpkBuilder` / `compile_scene_to_gpk`: канонический JSON сцены, материалы PBR, аудио-рецепты, примитивы и Sculta/GLB-модели → `PbrVertex` + `u32` индексы + предвычисленные meshlets 64v/126t; сортировка по `(kind, name)`, выравнивание секций по 64 байта, SHA-256 целостности.
4. Zero-copy читатель `GpkArchive`: `from_file` / `from_bytes`, проверка magic/version/границ/SHA-256, `mesh_view` → `&[PbrVertex]`, `&[u32]`, `&[Meshlet]` без аллокаций и копий, `scene_spec`, `manifest`, `verify_integrity`, `inspect_report`.
5. `AssetVfs` (монтирование нескольких `.gpk` с приоритетами + loose-каталог dev hot-override) и `AssetStreamQueue` (детерминированный бюджет `max_bytes_per_tick` / `max_assets_per_tick`, совместимость с `ChunkCoord` из `gera-stream`).
6. CLI: `gera pack <scene> [-o out.gpk]` и `gera pack --inspect <file.gpk>`; `gera bench --assets` и секция `assets_gpk` в общем отчёте. MCP: инструмент `gera_pack` (режимы `compile` / `inspect`).

### Критерии готовности (DoD) — выполнены ✅
- Загрузка скомпилированного `.gpk` (чтение файла + копия в выровненный буфер + проверка SHA-256): **0.236 мс** из файла, **0.232 мс** из памяти — бюджет **< 1 мс** выполнен.
- Латентность zero-copy `mesh_view`: **76.2 нс**; zero-copy подтверждён (указатели срезов лежат внутри `AlignedBuffer`).
- Холодное декодирование GLB + `build_meshlets` для моделей демо-сцены: **0.140 мс**; отношение времени холодного пути ко времени загрузки `.gpk`: **0.59×**. Демо-сцена мала (636 вершин), поэтому скалярная safe-Rust проверка SHA-256 занимает основную часть загрузки, и загрузка `.gpk` здесь не быстрее холодного декодирования; zero-copy `mesh_view` быстрее холодного пути в **1839×**.
- Размер `.gpk` демо-сцены `examples/sculta_audio_demo/scene.json`: **55 808 байт**, 10 ассетов, 4 меша, 13 meshlets; компиляция **0.751 мс**.
- Побитовый детерминизм: `sha256sum` двух независимых сборок совпадает (**e82f3cb9d02d109e1d6d4d914832cb7b152d0e1f3393b34d5808d96d7aa5cbdc**), `cmp` — идентичны.
- `cargo test --workspace` — **107 тестов зелёные**; `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**.
- **0** пакетов Bevy в `Cargo.lock` (161 пакет, +1 внутренний `gera-assets`, 0 новых внешних зависимостей), release-бинарник **16.73 МБ**.

## Этап 11. Скелетная анимация (`gera-anim`) и AI-native UI (`gera-ui`) — **ЗАВЕРШЁН ✅ (28.12.2026)**
- `gera-anim` (`crates/gera-anim`, `unsafe_code = "forbid"`):
  - SoA-скелет (`Skeleton`, `SkeletonSpec`) с топологической сортировкой родителей (`parents[i] < i`), bind/inverse-bind матрицами и процедурными генераторами (`procedural_humanoid`, `procedural_chain`).
  - ACL-подобное квантование каналов: `PackedQuat` (Smallest-Three, 8 байт `Pod`, угловая ошибка `< 5e-5` рад) и `PackedVec3` (range-квантование `[u16; 3]`, 8 байт `Pod`), сжатие ключей **1.67×**.
  - Детерминированное сэмплирование по фиксированному тику (`sample_clip(skeleton, clip, tick, sim_hz)`), линейный (`blend_linear`) и аддитивный (`blend_additive`) блендинг, вычисление матричной палитры LBS и дуальных кватернионов DQS, детерминированные `pose_hash` / `palette_hash`.
  - CPU-эталон LBS и DQS (`skin_vertices_cpu`, `skin_vertices_dqs_cpu`) + **GPU compute skinning** на WGSL (`shaders/skinning.wgsl`, `@compute @workgroup_size(64)`, `GpuSkinner` поверх `wgpu 30`) с автопроверкой против CPU-эталона (макс. ошибка **9.54e-7**).
  - Обратно совместимое запекание в `.gpk` v1 (`AssetKind::Skeleton = 6`, `AssetKind::AnimClip = 7`, POD-секции `GSK1` и `GAC1`, 64-байтное выравнивание, SHA-256 целостность) + zero-unsafe импортер glTF 2.0 `.glb` (`skins` + `animations`).
- `gera-ui` (`crates/gera-ui`, `unsafe_code = "forbid"`, **0 новых внешних зависимостей**):
  - Декларативное UI-дерево в JSON (`UiTreeSpec`) с Draft 2020-12 JSON Schema через `schemars`.
  - Детерминированный 2-проходный Clay/Flexbox-подмножество layout (`Row`/`Column`, `Auto`/`Px`/`Percent`/`Grow`, `padding`, `gap`, `align_items`, `justify_content`, `min`/`max`, измерение текста).
  - Retained-арена (`UiTree`) с dirty-флагом, мутациями (`set_text`, `set_progress`, `set_visible`), `hit_test`, и AccessKit-подобным `UiSnapshot` JSON с `layout_hash`.
  - Плоский GPU-ready POD-список квадов `UiQuad` (64 байта, для `gera-render`) + детерминированный headless software-растеризатор в RGBA8/PNG со встроенным 5×7 шрифтом.
- Интеграция: CLI `gera anim --inspect / --gpk-out / --schema`, `gera ui --snapshot / --png / --schema`, секции `anim` и `ui` в `gera bench` (`--anim`, `--ui`), MCP-инструменты `gera_anim_inspect` и `gera_ui_snapshot` (всего 10 MCP-инструментов), декларативные ассерты `anim_pose_deterministic` и `ui_snapshot_valid` в `gera-test`, демо `examples/anim_ui_demo/`, исследование `research/13-phase11-anim-and-ui.md`.
- **DoD (Release-замеры, 28.12.2026):**
  - `gera-anim` (64 кости): сэмплирование 2 клипов + линейный и аддитивный блендинг — **12.75 мкс**; CPU LBS скиннинг 10 000 вершин — **114.94 мкс** (**87.00 млн вершин/с**); GPU compute WGSL скиннинг (`llvmpipe`) 10 000 вершин — **0.750 мс**, макс. расхождение с CPU **9.54e-7**; размер `.gpk` (64 кости + 2 клипа) — **30 976 байт**.
  - `gera-ui` (257 узлов): 2-проходный Flex-layout — **11.56 мкс** (**0.0116 мс**); генерация 240 `UiQuad` — **2.63 мкс**; headless-растеризация HUD 640×360 в RGBA8 — **6.32 мс**.
  - Побитовый детерминизм подтверждён: идентичные `pose_hash` (`b934cb0e2d50ea42`), `layout_hash` (`25e118cda3596021`), `cmp` + `sha256sum` двух независимых сборок `.gpk` (`6f945171af82b0dbfc0f353cf7817c203b3ca09cb649f6df03bf2da2136a1e9f`) и UI PNG (`5473101194bdcf8574b1423f1d318e2760d8c4c19968a396f7a415d08043262f`).
  - `cargo test --workspace` — **116 тестов зелёные**; `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**.
  - **0** пакетов Bevy в `Cargo.lock` (163 пакета, +2 внутренних `gera-anim` и `gera-ui`, **0 новых внешних зависимостей**), release-бинарник **17.84 МБ**.

## Этап 12. Навигация (`gera-nav`) и Visibility Buffer / DDGI — **ЗАВЕРШЁН ✅ (28.12.2026)**
- `gera-nav` (`crates/gera-nav`, `unsafe_code = "forbid"`, **0 новых внешних зависимостей**):
  - Построение детерминированного 2.5D heightfield-навмеша (`NavMesh`) из треугольной геометрии, zero-copy `.gpk` (`build_from_gpk`) или инстансов сцены (`build_from_render_instances`) с параметрами агента (`radius`, `height`, `max_slope_deg`, `step_height`, `cell_size`), эрозией препятствий и BFS-разметкой связных регионов.
  - Детерминированный 8-связный A* с побитовым tie-break `(f_bits, h_bits, cell_idx)`, запретом срезания углов и сглаживанием пути (funnel / supercover line-of-sight string-pulling), с детерминированными `navmesh_hash` и `path_hash`.
  - Детерминированное локальное избегание ORCA/RVO2 (`CrowdSim`, SoA-массивы, синхронный Jacobi-апдейт на фиксированном тике, 1D+2D LP-решатель, `crowd_hash`).
  - Обратно совместимое запекание в `.gpk` v1 (`AssetKind::NavMesh = 8`, 16-байтно выровненная POD-секция `GNV1`) и Draft 2020-12 JSON Schema (`schemars`).
- Visibility Buffer + DDGI (`crates/gera-render`):
  - `R32Uint` Visibility Buffer (`shaders/visbuffer.wgsl`) с Programmable Vertex Pulling (PVP, без `SHADER_PRIMITIVE_INDEX` и 64-битных атомиков — 100% паритет Vulkan / Mesa Lavapipe).
  - Отложенный fullscreen-проход resolve (`shaders/vis_resolve.wgsl`): аналитические перспективно-корректные барицентрики, Cook-Torrance PBR + 3×3 PCF CSM тени + режимы отладки (`pbr_ddgi`, `meshlet_id`, `triangle_id`, `ddgi_only`).
  - Детерминированный DDGI (`ddgi.rs`, Majercik 2019): 3D-сетка октаэдрических зондов (`6×6` + 1-тексельная завёрнутая граница = `8×8`) irradiance + Chebyshev visibility moments, сферическая трассировка Фибоначчи с классификацией активных/неактивных зондов и `ddgi_hash`.
  - Pure-Rust метрики сравнения изображений (`image_metrics.rs`): PSNR (дБ), 8×8 блочный яркостный SSIM, MAE, RMSE, PNG encode/decode.
- Интеграция: CLI `gera nav` (`--gpk`, `--gpk-out`, `--path`, `--start`, `--goal`, `--crowd-agents`, `--schema`), флаги `gera render --visbuffer --ddgi --vis-mode --reference`, секции `nav` и `visbuffer` в `gera bench` (`--nav`, `--visbuffer`), MCP-инструменты `gera_nav_path` и `gera_render_visbuffer` (всего **12** MCP-инструментов), декларативные ассерты `nav_path_deterministic` и `image_matches_reference` в `gera-test`, демо `examples/nav_gi_demo/`, исследование `research/14-phase12-nav-visbuffer-ddgi.md`.
- **DoD (Release-замеры, 28.12.2026):**
  - `gera-nav`: построение навмеша (6 400 ячеек, 6 104 проходимых, 3 региона) — **0.465 мс**; A* + funnel — **256.55 мкс/запрос** (**3 898 запросов/с**, 5 точек, 18.32 м); ORCA 64 агента — **34.97 мкс/тик**; `.gpk` (`GNV1`) — **45 760 байт**.
  - Visibility Buffer + DDGI (`llvmpipe`, 640×360, 48 зондов / 44 активных, 48 лучей/зонд): обновление DDGI — **2.714 мс**, GPU-кадр (CSM + VisBuffer + Resolve) — **12.500 мс**, итоговый кадр — **15.233 мс**.
  - Побитовый детерминизм подтверждён: идентичные `navmesh_hash` (`2f42dbcb5bb707eb`), `path_hash` (`027ee2d610dc6424`), `crowd_hash` (`8d108dedacc3b20f`), `ddgi_hash` (`99a9112772593a32`), `cmp` + `sha256sum` для повторных сборок `.gpk` (`8c6eaa3b91aa721f156285c21e217748f2f8ee7d447cf1387734e7ecd1514dd9`) и эталонного PNG 320×240 (`34f17c42c1440e22b3dc94a73d0350fbdb732b45f2c221e11ed0af1e9875d0b1`, `SSIM = 1.000000`, `PSNR = inf`, `MAE = 0.0`).
  - `gera test examples/nav_gi_demo/scene.test.json` — **PASS (3/3 ассерта)**.
  - `cargo test --workspace` — **121 тест зелёный**; `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**.
  - **0** пакетов Bevy в `Cargo.lock` (**164** пакета, +1 внутренний `gera-nav`, **0 новых внешних зависимостей**), release-бинарник **18.44 МБ** (19 338 800 байт).

## Этап 13. Хот-релоад ассетов, детерминированный скриптинг и стриминг виртуальной геометрии — **ЗАВЕРШЁН ✅ (29.12.2026)**
- **`gera-script`** (`crates/gera-script`, `unsafe_code` = forbid, **0 новых внешних зависимостей**):
  - Декларативный JSON-граф → регистровый байткод → детерминированная ВМ Q32.32; Draft 2020-12 JSON Schema.
  - Лимиты топлива на сущность и тик, атомарный откат запуска скрипта при ошибке, ошибки с указанием узла, доступ к ECS и событиям только по `capabilities`, `script_hash`.
- **Hot-reload** в `gera-assets::AssetVfs` и `gera-script::HotRuntime:`
  - Поколения сцен, UI, скриптов и `.gpk`-оверлеев; очередь транзакций, применяемая перед фиксированным тиком; отклонение некорректных изменений; история из 8 версий; `reload_hash`, `content_hash` и журнал.
  - Политики preserve и reset; режим наблюдения за каталогом. Тест `cold_start_matches_reset_reload_with_gpk` сравнивает каждый тик после перезагрузки с холодным стартом.
- **Виртуальная геометрия** в `gera-render::virtual_geometry:`
  - DAG кластеров поверх meshlets, группировка и QEM-упрощение с закреплением границ, монотонная ошибка.
  - Выбор разреза по экранной ошибке и общему бюджету треугольников, страницы в памяти или файле, LRU-кеш, рендер через Visibility Buffer, `lod_hash`.
- Интеграция: CLI `gera script`, `gera reload`, gera render `--virtual-geometry` `--tri-budget`; секции script, `hot_reload`, `virtual_geometry` в gera bench; MCP `gera_script`, `gera_hot_reload`, `gera_virtual_geometry` (**15 инструментов**); ассерты `script_deterministic`, `hot_reload_deterministic`, `virtual_geometry_budget`; `examples/hotreload_script_vg_demo/`; `schemas/script.schema.json` и `schemas/reload.schema.json`; исследование `research/15-phase13-hotreload-script-virtual-geometry.md`.
- **DoD (Release-замеры, 29.12.2026):**
  - Скрипт: компиляция **38.78 мкс**, 1 000 сущностей — **4.343 мс/тик**, **5.30 млн инструкций/с**.
  - Hot-reload: **18.53 мкс** на применение изменения VFS; встроенный сценарий 20 тиков — **0.695 мс**; повторные запуски дали одинаковые `reload_hash` = f4790fdab93bfd12 и `state_hash` = 9da5f6c745af5783.
  - DAG сферы 16 384 треугольника: построение **103.06 мс**, 565 кластеров, 9 уровней, 80 треугольников в корне.
  - Переключение LOD трёх сфер (640×360, 1 пиксель): 21 986 треугольников при Z=4 (25.59 мкс выбора), 14 796 при Z=7, 9 558 при Z=15, 6 764 при Z=40, 486 при Z=120 (2.67 мкс).
  - Кадр Visibility Buffer на llvmpipe (640×360): бюджет 1 000 → 950 треугольников, **3.837 мс**; 4 000 → 3 992, **6.729 мс**; 12 000 → 11 990, **10.959 мс**; 60 000 → 48 384, **27.070 мс**.
  - Двойной независимый запуск: JSON скрипта, JSON hot-reload и PNG совпали по cmp и sha256sum; SHA-256 PNG 0ed022f5bad445000a24cc64593093f8bbc6e8af3488cdad96edc975694b297d.
  - `examples/hotreload_script_vg_demo/demo.test.json` — **PASS (3/3 ассерта)**.
  - cargo test `--workspace` — **137 тестов зелёные**; cargo clippy `--workspace` `--all-targets` -- -D warnings — **0 предупреждений**.
  - **0** пакетов Bevy в `Cargo.lock` (**165** пакетов, +1 внутренний `gera-script`, **0 новых внешних зависимостей**), release-бинарник **21.31 МБ** (22 342 672 байта).

## Этап 14. Единый рантайм, live-инспекция и GPU-культинг виртуальной геометрии — **ЗАВЕРШЁН ✅ (29.12.2026)**
- **Единый рантайм:** GeraApp получил trait AppExtension; gera-script::app::UnifiedScripts выполняет hot-reload и скрипты перед XPBD-физикой. Политики preserve и reset, атомарный откат скриптового этапа при ошибке, блокировка вращения персонажей, обнаружение контактов покоя.
- **Контрольные точки и сеть:** контрольные точки в памяти и JSON-файл gera-unified-save-1; gera-net::rollback (GRB1) передаёт ввод и изменения ассетов, пересимулирует ошибочные предсказания и сверяет хэш каждого тика. Прежний сетевой протокол сохранён.
- **Live-инспекция:** MCP gera_unified, gera_live, gera_live_assets, gera_live_trace, gera_clusters (**20 инструментов**); CLI gera unified, gera live, gera clusters, gera bench --unified.
- **Виртуальная геометрия:** AssetKind::ClusterDag = 9, секция GCD1 в совместимом .gpk v1; чтение только метаданных при открытии; AsyncGeometryStreamer; двухпроходное WGSL-отсечение по пирамиде видимости и Hi-Z с CPU-эталоном.
- Ассерты unified_rollback_deterministic и cluster_culling_conservative; examples/unified_runtime_demo/; схемы unified, unified-save, live, rollback, cluster-dag; research/16-phase14-unified-runtime-live-inspect-gpu-culling.md. Новых внешних зависимостей нет.
- **DoD (Release-замеры, 29.12.2026):**
  - Сетевой клиент и сервер после 130 тиков: одинаковый хэш **2a587d3718842d79**, 6 rollback, 130 проверенных хэшей, 1 применённый и 1 отклонённый hot-reload.
  - GPU и CPU дали одинаковую видимость: 0 кластеров потеряно GPU в обоих нагрузочных тестах (llvmpipe).
  - Двойной независимый запуск: одинаковый SHA-256 **9d97254ecacda92df0d36fb32aec5b3f4b7a97402090075512a7ced907bec58a**.
  - cargo test --workspace: **144 passed, 0 failed**; clippy -D warnings: **0 предупреждений**; демо — **PASS (2/2 ассерта)**; Bevy в Cargo.lock — **0**.

| Измерение (Release) | Результат |
|---|---|
| Единый тик, 3 сущности, без трассировки / effects / instructions | 68.15 / 65.51 / 70.69 мкс |
| Сохранение / восстановление контрольной точки в памяти | 9.98 / 14.93 мкс |
| Сервер и клиент, 130 тиков с потерями пакетов | 32.92 мс; 6 rollback, 24 пересимулированных тика, 0 рассинхронизаций |
| Построение DAG сферы 16 384 треугольника (565 кластеров, 9 уровней) | 100.80 мс |
| Открытие запечённого DAG из .gpk без перестроения | 0.103 мс (медиана) |
| Асинхронная загрузка 128 страниц | 12.00 мс |
| Отсечение 33 005 кластеров DAG, CPU / GPU | 3.663 / 3.032 мс |
| Отсечение 100 000 синтетических кластеров, CPU / GPU | 4.937 / 4.613 мс |

### Ограничения

- Файловая контрольная точка сохраняет мир, генератор случайных чисел, скрипты и ассеты, но не состояние аудиодвижка (при загрузке аудио инициализируется заново). Полное аудио сохраняется только в контрольной точке в памяти.
- Сетевой единый rollback реализован в GRB1 (RollbackServer / RollbackClient) и проверяется через симулированную сеть. Прежний протокол NetServer / NetClient остался для совместимости.
- GPU-отсечение возвращает результат на CPU через readback; его косвенные аргументы пока не передаются напрямую в растеризацию Visibility Buffer. Пирамида Hi-Z строится на CPU. В CLI и MCP для проверки используются синтетические буферы глубины.
- Автоматическое использование запечённого DAG существующим рендером поддерживается для .gpk с мешами; упакованная сцена внутри .gpk по-прежнему строится из описания сцены.

## Этап 15. Полностью GPU-driven виртуальный рендер и игровой персонаж — **ЗАВЕРШЁН ✅ (30.12.2026)**
- **GPU-driven кадр (`gera-render::gpu_driven`):** Hi-Z строится на GPU (`shaders/hiz_build.wgsl`: copy + 8×8 max-reduce, CPU-эталон `DepthPyramid`), двухпроходное отсечение кластеров (`shaders/gpu_cull.wgsl`: `cs_reset` → `cs_early` → raster early → Hi-Z → `cs_prepare_late` → `cs_late` через `dispatch_workgroups_indirect` → raster late → Hi-Z следующего кадра). GPU пишет `instance_count` для `draw_indirect` в `ClusterVisRaster` (`shaders/cluster_raster.wgsl`, VisBuffer `((candidate+1)<<7)|tri`). В кадре без проверки CPU ничего не читает с GPU.
- **Стриминг по обратной связи GPU (`virtual_geometry::feedback`):** `atomicMax` приоритета (ошибка × фокус / расстояние) в слот страницы, `decode_feedback`, развёртывание зависимостей с наследованием приоритета, пакеты страниц нескольких DAG, единый бюджет памяти с вытеснением по (приоритет, last_used); закреплённые страницы и нужные зависимостям не вытесняются.
- **Персонаж (новый крейт `gera-character`):** `gera_physics::step_character` — кинематическая капсула (скольжение, max slope, автоподъём на ступень, прилипание к земле, прыжок, опора на кромке); `gera_anim::AnimGraph` — декларативный граф состояний с 1D-блендом и целочисленным временем; `gera_physics::Ragdoll` — XPBD-частицы со ball-socket/distance-range соединениями, создаётся из текущей позы скелета. `CharacterRuntime` — `AppExtension` единого рантайма: состояние входит в контрольные точки, хэш единого состояния и rollback GRB1.
- **Бинарные точки и реплеи (`gera-core::binary`, `gera-core::replay`, `gera-audio::state`):** GCP1 (LEB128, таблица строк, FNV-1a64-трейлер) с полным состоянием аудио GAU1 и состоянием расширения (`AppExtension::encode_checkpoint`); GRP1 = начальная GCP1 + ввод + хэш каждого тика, `verify_replay` находит первый расходящийся тик.
- **Поздний вход и реальный транспорт (`gera-net::session`):** снимок GLJ1 (GCP1 + ожидаемый хэш), `RollbackServer::late_join_snapshot`, `RollbackClient::join`, `FragmentingTransport` (GFR1, запрос пропусков GNK1), пакеты ввода клиентов GIN1, `run_udp_late_join` по UDP loopback.
- **Инструменты:** CLI `gera gpu-frame`, `gera character`, `gera replay`, `gera late-join`, `gera bench --phase15`; MCP `gera_gpu_frame`, `gera_character`, `gera_replay`, `gera_late_join` (**24 инструмента**); ассерты `gpu_driven_frame`, `character_deterministic`, `replay_verified`, `late_join_synced`; схемы character, character-report, anim-graph, gpu-frame, late-join (**15 схем**); `examples/character_gpu_demo/`; `research/17-phase15-gpu-driven-character-late-join.md`. Новых внешних зависимостей нет.
- **DoD (Release-замеры, 30.12.2026, GPU — llvmpipe LLVM 19.1.7):**
  - Кадр большого мира без обязательного readback: 576 экземпляров (2 DAG), 10 замеренных кадров — **0 байт** GPU→CPU, медиана **22.22 мс** на кадр (320×240).
  - Срез CPU/GPU по консервативности: **0 потерянных кластеров** во всех проверенных кадрах; Hi-Z GPU совпал с CPU-эталоном побитно; разделение early/late и косвенные аргументы согласованы.
  - Детерминированный контроллер с анимацией: двойной запуск `gera character` дал одинаковый SHA-256 итоговой GCP1 **827c97c47b41bd7a4aaeac06ae96ca592ce17cdefb45964e74a04b080bb8b1b4** (совпал в debug- и release-сборках), SHA-256 реплея **38e27039e1834f6ab44895b37a1545ebc62aad5d2893c97fd43fceba1f29128e**; посещены состояния idle → locomotion → jump → ragdoll.
  - Поздний вход по UDP: оба клиента и сервер — хэш **1b684308018b14d8** после 240 тиков, 0 рассинхронизаций, потерянный фрагмент снимка восстановлен через GNK1.
  - cargo test --workspace: **163 passed, 0 failed, 1 ignored**; clippy -D warnings: **0 предупреждений**; демо — **PASS (4/4 ассерта)**; Bevy в Cargo.lock — **0**.

| Измерение (Release) | Результат |
|---|---|
| Тик персонажей: 2 / 32 персонажа (контроллер + граф + события) | 86.00 / 201.34 мкс |
| GCP1 (тик 240, со звуком и персонажами): размер / кодирование / декодирование | 41 960 Б / 90.82 / 140.45 мкс |
| Клонирование `WorldCheckpoint` в памяти (для сравнения) | 124.61 мкс |
| Реплей GRP1 420 тиков: размер / проверка в новом приложении | 38 918 Б / 34.38 мс |
| Поздний вход UDP loopback, 240 тиков: снимок / фрагменты / время прогона | 42 160 Б / 39 (1 GNK1) / 204.61 мс |
| GPU-кадр 576 экземпляров: построение DAG / кандидаты по кадрам | 25.98 мс / 444 → 646 → 1131 → 1608 |
| Последний проверенный кадр: early / late / перекрыто / вне пирамиды | 1389 / 29 / 113 / 77 |
| Стриминг по обратной связи за 4 кадра: страниц загружено / пакетов нескольких DAG | 18 / 4 |

### Ограничения
- Выбор LOD-разреза DAG выполняется на CPU; при изменении разреза список кандидатов загружается CPU→GPU (это не readback). Обратная связь стриминга в рабочем режиме читается асинхронно (`map_async` без ожидания).
- «Большой мир» — синтетическая сетка из 576 экземпляров при 320×240 на llvmpipe; страницы декодируются из DAG в памяти, а не с диска.
- Ragdoll — частицы без угловых ограничений; в режиме ragdoll хэш позы берётся из состояния частиц, поза скелета не перестраивается.
- Контроллер работает против статических тел (коробки/OBB/сферы/капсулы), не толкает динамические тела и не поворачивает сущность.
- GCP1 не хранит накопленную WAV-запись (`AudioEngine::recorded`); всё состояние синтеза сохраняется, продолжение бит-в-бит. Полная запись — `encode_state()` GAU1.
- Поздний вход проверен на UDP loopback; нет шифрования, аутентификации и согласования задержки ввода; ввод клиента применяется на тике получения сервером.

## Этап 16. GPU-выбор LOD, реальный открытый мир и сетевой персонаж — **ЗАВЕРШЁН ✅ (30.12.2026)**
- **GPU-выбор LOD-среза (`gera-render::gpu_driven::lod`, `shaders/gpu_lod.wgsl`):** иерархия групп DAG с монотонными ошибками и охватывающими сферами, BVH групп (BRANCH 4), поуровневый обход косвенными диспетчами (`cs_clear → cs_seed → (cs_prepare → cs_traverse) × уровни`) без persistent threads и без CPU-списка кандидатов. Правило Nanite: selected(c) = (корень ∨ refine(consumer)) ∧ ¬(producer ∧ refine(producer)), refine(g) = resident(g) ∧ ошибка(g) > порог. Детерминированные слоты (база экземпляра + id кластера), GPU-пул слотов страниц `PagePool` (закреплённые корни + потоковые), нерезидентные страницы уходят в feedback-буфер. CPU-эталон `GpuLodData::reference` — побитная сверка, `cut_violations` (дыры/перекрытия среза), borderline ε = 1e-4.
- **Открытый мир (`gera-assets::open_world`, `gera-stream::tiles`, `virtual_geometry::compress`):** страницы DAG сжимаются GVGZ (byte-plane shuffle + дельта + LZ77 в стиле LZ4, без зависимостей), пишутся в .gpk и читаются с диска file-backed по GPU-обратной связи в бюджете памяти; тайлы мира в f64 с Floating Origin (`WorldTiles`: загрузка/выгрузка, сдвиг origin, отчёт точности); при смене тайлов/origin пересобирается набор GPU-LOD.
- **Ragdoll, IK, толкание (`gera-physics::rigid_ragdoll`, `gera-anim::ik`, `gera-physics::character`):** твёрдые тела XPBD (Müller 2020) с ball-socket и пределами swing/twist (50°/30° по умолчанию), обратная запись позы в скелет (повороты + трансляции из якорей), аналитический двухзвенный IK стоп по лучу вниз, капсула толкает динамические AABB неупругим импульсом с массой персонажа. Всё в состоянии `CharacterRuntime` (GCH1), в контрольных точках и rollback.
- **Сетевой персонаж (`gera-net::crypto`, `::secure`, `::net_character`):** ChaCha20-Poly1305 и HChaCha20 по RFC 8439 (сверка с тест-векторами RFC), `SecureTransport` — рукопожатие PSK GSH1/GSW1 со свежими ключами направлений, пакеты GSE1 с seq-nonce и окном анти-повтора 4096; согласование задержки ввода по 8 пингам (delay = clamp(⌈max RTT/2⌉+1, 1, 10)), ввод GNI1 с seq/дедупликацией/подтверждением GIA1 и переотправкой, интерполяция удалённых персонажей по снимкам GCS1, ресинк GRS1 → снимок GLJ1 → догон. Исправлены две ошибки фрагментации Этапа 15 (повторный старый фрагмент стирал новые сборки; кэш досылки в 16 сообщений вытеснял снимок), GNK1 — раз в ≈ RTT/2 тиков с пределом попыток.
- **Инструменты:** CLI `gera gpu-lod`, `gera open-world`, `gera ragdoll`, `gera net-character`, `gera bench --phase16`; MCP `gera_gpu_lod`, `gera_open_world`, `gera_ragdoll`, `gera_net_character` (**28 инструментов**); ассерты `gpu_lod_exact`, `open_world_streamed`, `ragdoll_within_limits`, `net_character_synced`; схемы gpu-lod, open-world, net-character (**18 схем**); `examples/phase16_demo/`; `research/18-phase16-gpu-lod-open-world-net-character.md`. Новых внешних зависимостей нет (166 пакетов в Cargo.lock, Bevy — 0).
- **DoD (Release-замеры, 30.12.2026, GPU — llvmpipe LLVM 19.1.7):**
  - Кадр без CPU-подготовки кандидатов: 576 экземпляров (2 DAG, 4 уровня BVH, 89 узлов, 44 352 слота), **0 несовпадений с CPU-эталоном, 0 borderline, 0 нарушений среза, 0 потерянных кластеров** во всех проверенных кадрах; 10 замеряемых кадров — **0 байт** GPU→CPU, кадр **19.61 / 24.09 мс** (два прогона bench) против **20.63 мс** у CPU-выбора Этапа 15 в тот же день — на llvmpipe в пределах разброса; хэши детерминизма двух проходов совпали.
  - Стриминг с диска в бюджете: .gpk 108 928 Б, страницы 186 318 → 101 742 Б (**0.546**), декодирование **246.9–252.8 МБ/с**; 26 кадров: **15 страниц / 90 873 Б с диска**, пик резидентной памяти **204 372 Б при бюджете 524 288 Б**, 3 сдвига origin, 7 пересборок (медиана 6.93 мс), 43 загрузки / 23 выгрузки тайлов; ошибка Floating Origin на 1e7 м — **3.7e-6 м** против **0.499 м** у наивного f32; run_hash одинаков в двух запусках (`31cca3bdf9d4ad5d`).
  - Ragdoll/IK (демо, 420 тиков): ошибка шарниров **0.011 м**, превышение swing **0.034 рад**, twist **0.015 рад**, ошибка записанной позы **0.017 м** (120 кадров), IK — 1 256 решений, ошибка ≤ **9.0e-7 м**; 7 толчков ящика (импульс 24 Н·с); реплей и возобновление совпали, SHA-256 GCP1 одинаков в двух запусках (`498d2979…c2fc`). Тик 2 персонажей **77.6 мкс**, 32 персонажей **276.1 мкс**.
  - Два персонажа по сети (360 тиков, задержка 3 ± 2 тика, 10 % потерь, 2 % дублей, 2 % перестановок): RTT 6–10 тиков → задержка ввода **6**, интерполяция **7** тиков; потеряно **390–393** из ~3 700 пакетов; **0 неожиданных рассинхронизаций**, намеренная порча клиента B найдена по хэшу и исправлена ресинком за **22–28 тиков** (снимок ~42 КБ); финальные хэши сервера и обоих клиентов равны (`d07a765eea41a577`), run_hash одинаков в двух запусках; ошибка интерполяции удалённого персонажа — макс. **0.0083 / 0.035 м** (сред. 4.7e-5 / 3.5e-4 м) против **0.17 / 0.27 м** у предсказанного «как есть», 0 голодных кадров; поддельные пакеты отклонены (6 из 8, остальные потеряла сеть); 0.86 мс на тик всей симуляции (сервер + 2 клиента).
  - ChaCha20-Poly1305 (пакеты 1 КБ): шифрование **278 МБ/с** (3.5 мкс/пакет), расшифрование **285 МБ/с**.
  - `cargo test --workspace` — **180 зелёных, 0 упавших, 1 ignored** (+17); `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**; демо `examples/phase16_demo/demo.test.json` — **PASS 4/4**; release-бинарник 30 439 288 Б.

### Ограничения
- Обход GPU-LOD поуровневый: число проходов = глубина BVH (4 для 576 экземпляров); очередь узлов ограничена ёмкостью (при переполнении счётчик клампится). Нет отсечения поддеревьев BVH по Hi-Z (только по ошибке/резидентности; отсечение кластеров — как в Этапе 15).
- Открытый мир — процедурные тайлы из 2 DAG (сфера/капсула), один .gpk; нет асинхронного ввода-вывода (чтение синхронное на границе кадра), нет распаковки на GPU, вытеснение при бюджете 512 КБ не потребовалось.
- Ragdoll: изотропная «стержневая» инерция, столкновения тел — сферы со статикой; ragdoll ↔ динамические тела не взаимодействуют. Ящики в демо без гравитации: в ядре физики нет столкновений dynamic ↔ static для AABB-ящиков.
- Сеть: только PSK (нет обмена ключами по открытому ключу/сертификатов); собственная криптография проверена тест-векторами RFC, но не проходила внешний аудит; ресинк передаёт полный снимок (~42 КБ), без дельты; проверено на симулированной сети (InMemory), не на реальном UDP с потерями.
- Хэши Этапа 15 изменились: поза персонажа теперь с IK, кодирование ragdoll — GCH1 твёрдых тел.

## Этап 17. Реальная сеть, мир и анимация в продакшен-масштабе *(ЗАПЛАНИРОВАН)*
- Сеть: обмен ключами X25519 (Noise NK/IK) поверх `SecureTransport`, проверка на реальном UDP с netem-потерями, дельта-снимки ресинка, 4–8 игроков, интерест-менеджмент персонажей.
- Мир: асинхронный ввод-вывод страниц (пул потоков gera-jobs), несколько .gpk тайлов с реальными ассетами Sculta, отсечение BVH групп по Hi-Z на GPU, вытеснение под давлением бюджета.
- Физика/анимация: столкновения dynamic ↔ static для AABB/OBB в ядре, ragdoll ↔ динамические тела, переход ragdoll → анимация (get-up), IK рук/взгляда, motion matching (исследование).
- Рендер: замер GPU-LOD на аппаратном GPU (Vulkan) против llvmpipe, 4K, ≥ 10 000 экземпляров.
- DoD: 4 игрока по реальному UDP с 10 % потерь без рассинхронизации; открытый мир с реальными ассетами в бюджете памяти без фризов > 2 мс на подгрузку; release-бенчмарки, CLI, MCP, демо.
