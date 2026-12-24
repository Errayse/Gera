# Gera — Сверхлёгкий AAA AI-Native игровой движок с нуля на Rust

**Gera** — это собственный модульный игровой движок на **Pure Rust (Edition 2024, MSRV `1.97.1`)** без зависимости от Bevy или сторонних монолитных движков. Движок строится вокруг двух главных целей:

1. **Максимальная понятность и удобство для ИИ-агентов** — декларативные JSON/RON-сцены и механики, семантические селекторы (`@player`, `tag:enemy`, `near(@player, 5.0)`), delta-first JSON-инспекция ECS, Spatial Contact Graph, декларативный `RenderGraph` с JSON-телеметрией `RenderStats`, встроенный headless-рендер (`quad` PNG) и детерминированный тестовый раннер (`.test.json` + Golden PNG SSIM/PSNR).
2. **Максимальная производительность и лёгкость под ААА-проекты** — Data-Oriented Design (собственные zero-dependency ядра `gera-ecs` и `gera-jobs`), SIMD-математика с f64-миром (`gera-math`), zero-alloc горячий тик и **GPU-driven AAA-рендер `gera-render`** (compute frustum + Hi-Z culling, `draw_indexed_indirect`, meshlets 64v/126t, Cook-Torrance PBR, 3-каскадные CSM-тени).

---

## Текущий статус

- **Версия workspace:** `0.2.0` (Zero-Bevy Native Kernel + GPU-Driven AAA Renderer + Deterministic XPBD Physics & Open-World Streaming)
- **Завершённые этапы:**
 - **Этап 1** *(21.12.2026)* — Исследование, аудит среды, первичная спецификация.
 - **Этап 2** *(21.12.2026)* — Cargo workspace, `gera-schema` (Draft 2020-12 JSON Schema, валидатор, парсер селекторов), `gera-cli`, эталонные примеры.
 - **Этап 3** *(22.12.2026)* — `gera-core` (детерминированный рантайм, `FixedClock`, `WorldRng`, `SemanticRegistry`, механики, чекпоинты), `gera-scene` (AABB-размещение, префабы, патчи), `gera run`.
 - **Этап 4** *(22.12.2026)* — `gera-inspect` (delta-first инспекция, Spatial Contact Graph, JSON-RPC 2.0), `gera-headless` (`wgpu 30` + Lavapipe offscreen PNG + 4-view quad), `gera-test` (`.test.json`, `--randomize-schedule`, Golden PNG diff MAE/RMSE/PSNR/SSIM).
 - **Этап 5** *(23.12.2026)* — **Собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`) + `gera bench`**: полностью удалены все крейты `bevy_*` (`0` в `Cargo.lock`), реализованы `gera-math`, `gera-jobs`, `gera-ecs` и JSON-профилировщик `gera bench`.
 - **Этап 6** *(23.12.2026)* — **GPU-Driven AAA рендер (`gera-render`)**: декларативный `RenderGraph`, meshlets 64v/126t, GPU compute frustum + Hi-Z culling, `draw_indexed_indirect`, Cook-Torrance PBR, 3-каскадные CSM-тени с 3×3 PCF и ACES Filmic, интеграция в `gera-headless` и `gera bench`, 100% побитово детерминированный headless-паритет на Lavapipe.
 - **Этап 7** *(24.12.2026)* — **Детерминированная SoA-физика (`gera-physics`), параллельные DAG-волны (`gera-ecs`) и стриминг мира (`gera-stream`)**: собственный подшаговый XPBD-решатель (AABB/Sphere/Capsule/OBB, SpatialHash + BVH broadphase, 100% побитовый детерминизм SingleThread vs Parallel(4)), параллельный планировщик волн `ExecutionWave` с `SystemAccess`, 64-битный чанковый стриминг с Floating Origin, гистерезисом и LOD-кольцами, а также сквозная интеграция `OnContact` / `OnNear` и `physics_contacts` в `gera-core`, `gera-inspect`, `gera-test` и `gera bench`.
  - **Этап 8** *(24.12.2026)* — **Интеграция Sculta (`gera-sculta`) и детерминированное процедурное аудио (`gera-audio`)**: внешний CLI-мост к `sculta 0.4.7` без GPL-линковки, SHA-256 content-addressed кэш `.glb`, zero-unsafe GLB 2.0 декодер, загрузка Sculta/GLB-мешей в GPU-driven рендер (meshlets 64v/126t, PBR по подмешам, CSM, GPU culling), headless процедурный аудио-движок (SoA-голоса, DSP-рецепты, шины с ducking и лимитером, 3D-звук), действие `PlaySfx`, аудио-инспекция и аудио-ассерты в `gera test`.
- **Следующий этап:** **Этап 9** — Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`).

---

## Бенчмарки: Gera v2 Native Kernel + GPU-Driven Render (0 Bevy)

Все замеры выполнены на Linux x86_64 (Rust Edition 2024, `clang + mold`, `--release`, `unsafe_code = "forbid"`):

### 1. Ядро ECS / Jobs / Runtime (`gera bench --entities 100000 --ticks 10`)

| Метрика | До (Bevy 0.20.1) | После (Gera v2, 0 Bevy) | Изменение |
|---|---:|---:|---:|
| Крейтов `bevy_*` в `Cargo.lock` | `15` | **`0`** | **−100%** |
| Всего пакетов в `Cargo.lock` | `221` | **`156`** | **−65 (−29.4%)** |
| Размер release-бинарника `gera` | `16.74 МБ` | **`12.21 МБ`** (12 800 200 Б) | **−27.1%** |
| Spawn `100 000` сущностей (`Pos` + `Vel`) | `8 350 мкс` | **`6 130 мкс`** (16.31M/с) | **1.36× быстрее** |
| Iter_mut `100 000` сущностей | `241.60 мкс/тик` | **`159.37 мкс/тик`** (**627.5M/с**) | **1.52× быстрее** |
| Parallel jobs (`gera-jobs`, 100k chunks) | — | **`138.65 мкс/проход`** | 0 внешних зависимостей |
| Despawn `100 000` сущностей | `6 085 мкс` | **`1 529 мкс`** (65.40M/с) | **3.98× быстрее** |
| RSS RAM после `100 000` сущностей | `13 848 КБ` | **`10 684 КБ`** | **−22.8% RAM** |
| `GeraApp` тик `10 000` сущностей | `2 810.95 мкс/тик` | **`1 363.85 мкс/тик`** | **2.06× быстрее** |
| Тесты / Clippy (`-D warnings`) | 31 passed | **62 passed / 0 warnings** | `unsafe_code = "forbid"` |

### 2. GPU-Driven AAA рендер 10 000 инстансов (`render_gpu_driven` в `gera bench`)

| Параметр | Фактический результат (Mesa Lavapipe Vulkan, CPU) |
|---|---|
| Разрешение | `320 × 240` (RGBA8 sRGB + Depth32Float) |
| Всего инстансов | **`10 000`** |
| Видимых / отсечённых GPU frustum culling | **`935` видимых / `9 065` отсечено** (90.65%) |
| Indirect draw calls (`draw_indexed_indirect`) | **`5`** (0 per-entity bind groups) |
| Meshlets (64v / 126t, bounding sphere + normal cone) | **`26`** |
| CSM Shadow Maps (PSSM `λ = 0.75`, 3×3 PCF) | **`3` каскада** (512×512 Depth32Float array) |
| Hi-Z пирамида глубины (`R32Float`) | **`9` мип-уровней** |
| Время кадра (steady-state, software Vulkan) | **`439.78 мс`** (`llvmpipe LLVM 19.1.7`) |
| Побитовый детерминизм | **100%** (`headless_render_is_bitwise_deterministic`) |

### 3. Детерминированная SoA XPBD-физика 1 000 тел и стриминг мира (`gera bench`)

| Подсистема / Метрика | Фактический результат (`--release`) |
|---|---|
| `gera-physics`: 1 000 тел @ 60 Гц, 4 подшага (`SpatialHash`) | **`1.36 мс/тик`** (372.9 контактов/тик) |
| `gera-physics`: 1 000 тел @ 60 Гц, 4 подшага (`Bvh`) | **`2.49 мс/тик`** |
| `gera-physics`: 1 000 тел @ 60 Гц, 4 подшага (`Parallel(4)`) | **`1.91 мс/тик`** |
| Побитовый детерминизм (`SingleThread` == `Bvh` == `Parallel(4)`) | **`true`** (`0x6ccf3651e8590cf1`) |
| `gera-stream`: 100 тиков, путь 4 229 м на 100+ км | **`4.51 мкс/тик`**, 48 активных чанков, 8 сдвигов Floating Origin |
| Точность Floating Origin (`world_to_local` ↔ `local_to_world`) | **`0.0 м`** (`max_local_coord = 472.0 м`) |


### 4. Sculta CLI/GLB-мост и процедурное аудио (`gera bench`, секции `sculta_assets` и `audio`)

| Подсистема / Метрика | Фактический результат (`--release`) |
|---|---|
| `sculta eval --scene --strict --json` (холодный кэш, модель 616 вершин / 554 треугольника / 4 подмеша, GLB 21 672 Б) | **`207.28 мс`** |
| Повторный вызов — SHA-256 кэш-хит (чтение + проверка + декод) | **`0.259 мс`** (**≈799×** быстрее) |
| Zero-unsafe GLB 2.0 decode | **`59.9 мкс`** |
| Meshletize 64v/126t (4 подмеша → 13 meshlets) | **`19.9 мкс`** |
| `gera-audio`: 48 кГц stereo, 2 слоя на голос, до 39 активных голосов, 6 рецептов, фильтры/sweep/FM, шины + ducking + лимитер | **`0.504 мс/тик`** (≈ **33.1× realtime**) |
| Побитовый детерминизм PCM (два прогона) | **`true`** (`a480a9c0eae7a1a4`) |
| `gera render examples/sculta_audio_demo/scene.json --view quad` | 800×600, 20 414 Б, повтор побитово идентичен (`0fd20491…ba31`) |

---

## Архитектура и структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                         # Cargo workspace (v0.2.0, 15 crates, Rust Edition 2024, 0 Bevy deps, unsafe_code=forbid)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-math/                     # Слой 1: SIMD-математика поверх glam, f64 WorldPos, Transform, Aabb, Ray, Frustum
│   ├── gera-jobs/                     # Слой 1: zero-dependency lock-free chunk work-stealing JobPool + DeterministicSingleThread
│   ├── gera-ecs/                      # Слой 1: SoA ECS (EntityId, SparseSet<T>, TagSet, Resources, CommandBuffer, staged DAG + параллельные ExecutionWave)
│   ├── gera-physics/                  # Слой 2: детерминированная SoA XPBD-физика (AABB/Sphere/Capsule/OBB, SpatialHash & BVH, raycast, state_hash)
│   ├── gera-stream/                   # Слой 2: 64-битный чанковый стриминг мира (WorldPos, Floating Origin, гистерезис, LOD-кольца, StreamSummary)
│   ├── gera-schema/                   # Слой 2: декларативные схемы, парсер селекторов, JSON Schema Draft 2020-12, валидатор
│   ├── gera-core/                     # Слой 2: детерминированный рантайм GeraApp поверх gera-ecs, FixedClock, WorldRng, механики, чекпоинты
│   ├── gera-scene/                    # Слой 3: AABB-размещение (on_top_of/next_to/inside), префабы, патчи, загрузчик SceneSpec
│   ├── gera-inspect/                  # Слой 3: delta-first GeraInspector, Spatial Contact Graph, JSON-RPC 2.0 сервер
│   ├── gera-render/                   # Слой 3: GPU-driven AAA рендер (wgpu 30): RenderGraph, meshlets 64v/126t, CSM, compute frustum/Hi-Z culling, indirect PBR
│   ├── gera-headless/                 # Слой 3: автономный offscreen-рендерер поверх gera-render (single + 4-view quad PNG + JSON manifest с RenderStats)
│   ├── gera-test/                     # Слой 4: раннер .test.json, --randomize-schedule, pure-Rust Golden PNG diff (MAE/RMSE/PSNR/SSIM)
│   ├── gera-sculta/                   # Слой 2: внешний CLI-мост к Sculta (без GPL-линковки), SHA-256 кэш .glb, zero-unsafe GLB 2.0 декодер, реестр моделей
│   ├── gera-audio/                    # Слой 2: детерминированный headless процедурный аудио-движок (SoA-голоса, DSP-рецепты, шины, ducking, лимитер, 3D, WAV, AudioInspection)
│   └── gera-cli/                      # Слой 4: единый CLI `gera` (включая `gera bench` и `gera render`)
├── schemas/                           # Экспортированные Draft 2020-12 JSON Schema (project, scene, test)
├── examples/                          # Эталонные сцены и .test.json тесты
├── research/                          # Исследования (включая 06–09)
└── spec/                              # Архитектурная спецификация (01-architecture.md) и Roadmap (02-roadmap.md)
```

### GPU-Driven пайплайн `gera-render`
1. **`shadow_csm`** (`shadow.wgsl`) — отрисовка 3 каскадов CSM (PSSM `λ = 0.75`, texel snapping) в `Depth32Float` 2D array texture.
2. **`gpu_cull`** (`cull.wgsl`) — compute-шейдер (`@workgroup_size(64, 1, 1)`): frustum culling по 6 плоскостям + опциональный Hi-Z occlusion test, запись видимых индексов в непересекающиеся диапазоны `visible_indices` и атомарное заполнение `DrawIndexedIndirectArgs`.
3. **`main_pbr_indirect`** (`pbr.wgsl`) — Cook-Torrance PBR (GGX NDF, Smith-Schlick G, Fresnel-Schlick F), выбор каскада CSM + 3×3 PCF (`textureSampleCompareLevel`) + normal-offset bias, hemisphere ambient, ACES Filmic tone mapping; отрисовка всего мира за ≤ 5 вызовов `draw_indexed_indirect`.
4. **`hiz_build`** (`hiz.wgsl`) — построение полной `R32Float` мип-цепочки Hi-Z глубины (редукция `max` 2×2).

---

## Быстрый старт и команды

```bash
# 1. Прогнать все тесты (62 теста across 13 crates)
cargo test --workspace

# 2. Строгий Clippy (unsafe_code = forbid, unwrap_used = deny)
cargo clippy --workspace --all-targets -- -D warnings

# 3. Проверить 0 зависимостей от bevy_*
grep -c 'name = "bevy_' Cargo.lock || true

# 4. Запустить JSON-бенчмарк (100k ECS + 10k GPU-driven PBR/CSM)
cargo run --release -p gera-cli -- bench --entities 100000 --ticks 10

# 5. Команды CLI `gera`
cargo run -p gera-cli -- spec --topic scene
cargo run -p gera-cli -- validate examples/minimal_scene.json
cargo run -p gera-cli -- run examples/minimal_scene.json --ticks 60 --json
cargo run -p gera-cli -- inspect examples/minimal_scene.json --lint-spatial
cargo run --release -p gera-cli -- render examples/minimal_scene.json --view quad --out /tmp/quad.png
cargo run -p gera-cli -- test examples/minimal_scene.test.json --randomize-schedule

# 6. Этап 8: Sculta-модели + процедурное аудио
cargo run --release -p gera-cli -- render examples/sculta_audio_demo/scene.json --view quad --out /tmp/gera-phase8-quad.png
cargo run --release -p gera-cli -- test examples/sculta_audio_demo/scene.test.json
cargo run --release -p gera-cli -- audio examples/sculta_audio_demo/scene.json --ticks 120 --seed 8 --wav /tmp/demo.wav
cargo run --release -p gera-cli -- inspect examples/sculta_audio_demo/scene.json --audio --ticks 30
```

### Декларативное аудио и Sculta в сцене

```json
{ "kind": "sculta", "asset": "sculta:tower.sculta", "options": { "pivot": "base" } }
{ "kind": "sculta", "asset": "", "script": "crystal = cone(0.35, 0.0, h, segs=6)", "params": { "h": 0.9 } }
{ "kind": "gltf", "path": "hut.glb" }
...
"actions": [ { "kind": "play_sfx", "sfx": "thud", "at": "@crate", "once": true } ]
"audio": { "sample_rate": 48000, "listener": "main_cam", "buses": [ ... ], "sfx": [ { "name": "thud", "bus": "sfx", "spatial": true, "layers": [ ... ] } ] }
```

Кэш Sculta хранится в `.gera-cache/sculta/<sha256>.glb` (+ `.json`), каталог исключён из git. Sculta вызывается только как внешний процесс.

---

## Документация и исследования

- `research/06-from-scratch-aaa-architecture.md` — выбор языка (Rust vs C23/Zig), архитектура `gera-ecs`, GPU-driven рендер, XPBD-физика и стриминг.
- `research/07-phase5-native-ecs-and-jobs.md` — собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`).
- `research/08-phase6-gpu-driven-render.md` — GPU-driven AAA архитектура `gera-render` поверх `wgpu 30` и паритет hardware Vulkan ↔ Lavapipe.
- `research/09-phase7-deterministic-xpbd-physics-and-streaming.md` — детерминированная SoA XPBD-физика, параллельный DAG-планировщик волн и чанковый стриминг мира.
- `research/10-phase8-sculta-and-audio.md` — CLI-мост Sculta, SHA-256 кэш, GLB-декодер и детерминированное процедурное аудио.
- `spec/01-architecture.md` — актуальная слоистая архитектура v0.2 (Zero-Bevy).
- `spec/02-roadmap.md` — актуальная дорожная карта этапов 1–9 с критериями готовности (DoD).

---

## Лицензия

Двойная лицензия **MIT OR Apache-2.0** (аналогично Bevy). Интеграция со Sculta (GPL-3.0) на Этапе 5 выполняется строго через внешний процесс CLI/MCP без линковки в код движка.
