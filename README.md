# Gera — Сверхлёгкий AAA AI-Native игровой движок с нуля на Rust

**Gera** — это собственный модульный игровой движок на **Pure Rust (Edition 2024, MSRV `1.97.1`)** без зависимости от Bevy или сторонних монолитных движков. Движок строится вокруг двух главных целей:

1. **Максимальная понятность и удобство для ИИ-агентов** — декларативные JSON/RON-сцены и механики, семантические селекторы (`@player`, `tag:enemy`, `near(@player, 5.0)`), delta-first JSON-инспекция ECS, Spatial Contact Graph, декларативный `RenderGraph` с JSON-телеметрией `RenderStats`, встроенный headless-рендер (`quad` PNG) и детерминированный тестовый раннер (`.test.json` + Golden PNG SSIM/PSNR).
2. **Максимальная производительность и лёгкость под ААА-проекты** — Data-Oriented Design (собственные zero-dependency ядра `gera-ecs` и `gera-jobs`), SIMD-математика с f64-миром (`gera-math`), zero-alloc горячий тик и **GPU-driven AAA-рендер `gera-render`** (compute frustum + Hi-Z culling, `draw_indexed_indirect`, meshlets 64v/126t, Cook-Torrance PBR, 3-каскадные CSM-тени).

---

## Текущий статус

- **Версия workspace:** `0.2.0` (Zero-Bevy Native Kernel + GPU-Driven AAA Renderer + Deterministic XPBD Physics & Streaming + Sculta/Audio + Deterministic Netcode (`gera-net`) & AI-Native MCP (`gera-mcp`) + Zero-copy `.gpk` ассеты (`gera-assets`) + Скелетная анимация (`gera-anim`) & AI-native UI (`gera-ui`) + Навигация (`gera-nav`) & Visibility Buffer / DDGI + Хот-релоад + Детерминированный скриптинг (`gera-script`) & Виртуальная геометрия + Единый рантайм + GPU-driven кадр, игровой персонаж (`gera-character`), бинарные точки/реплеи и поздний вход — Этапы 1–15 ЗАВЕРШЕНЫ ✅)
- **Завершённые этапы:**
  - **Этап 1** *(21.12.2026)* — Исследование, аудит среды, первичная спецификация.
  - **Этап 2** *(21.12.2026)* — Cargo workspace, `gera-schema` (Draft 2020-12 JSON Schema, валидатор, парсер селекторов), `gera-cli`, эталонные примеры.
  - **Этап 3** *(22.12.2026)* — `gera-core` (детерминированный рантайм, `FixedClock`, `WorldRng`, `SemanticRegistry`, механики, чекпоинты), `gera-scene` (AABB-размещение, префабы, патчи), `gera run`.
  - **Этап 4** *(22.12.2026)* — `gera-inspect` (delta-first инспекция, Spatial Contact Graph, JSON-RPC 2.0), `gera-headless` (`wgpu 30` + Lavapipe offscreen PNG + 4-view quad), `gera-test` (`.test.json`, `--randomize-schedule`, Golden PNG diff MAE/RMSE/PSNR/SSIM).
  - **Этап 5** *(23.12.2026)* — **Собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`) + `gera bench`**: полностью удалены все крейты `bevy_*` (`0` в `Cargo.lock`), реализованы `gera-math`, `gera-jobs`, `gera-ecs` и JSON-профилировщик `gera bench`.
  - **Этап 6** *(23.12.2026)* — **GPU-Driven AAA рендер (`gera-render`)**: декларативный `RenderGraph`, meshlets 64v/126t, GPU compute frustum + Hi-Z culling, `draw_indexed_indirect`, Cook-Torrance PBR, 3-каскадные CSM-тени с 3×3 PCF и ACES Filmic, интеграция в `gera-headless` и `gera bench`, 100% побитово детерминированный headless-паритет на Lavapipe.
  - **Этап 7** *(24.12.2026)* — **Детерминированная SoA-физика (`gera-physics`), параллельные DAG-волны (`gera-ecs`) и стриминг мира (`gera-stream`)**: собственный подшаговый XPBD-решатель (AABB/Sphere/Capsule/OBB, SpatialHash + BVH broadphase, 100% побитовый детерминизм SingleThread vs Parallel(4)), параллельный планировщик волн `ExecutionWave` с `SystemAccess`, 64-битный чанковый стриминг с Floating Origin, гистерезисом и LOD-кольцами, а также сквозная интеграция `OnContact` / `OnNear` и `physics_contacts` в `gera-core`, `gera-inspect`, `gera-test` и `gera bench`.
  - **Этап 8** *(24.12.2026)* — **Интеграция Sculta (`gera-sculta`) и детерминированное процедурное аудио (`gera-audio`)**: внешний CLI-мост к `sculta 0.4.7` без GPL-линковки, SHA-256 content-addressed кэш `.glb`, zero-unsafe GLB 2.0 декодер, загрузка Sculta/GLB-мешей в GPU-driven рендер (meshlets 64v/126t, PBR по подмешам, CSM, GPU culling), headless процедурный аудио-движок (SoA-голоса, DSP-рецепты, шины с ducking и лимитером, 3D-звук), действие `PlaySfx`, аудио-инспекция и аудио-ассерты в `gera test`.
- **Этап 9** *(25.12.2026)* — **Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`)**: bit-level delta snapshots, prediction/rollback, interest management, MCP JSON-RPC 2.0 сервер поверх stdio с fused `gera_step_observe_render`.
- **Этап 10** *(25.12.2026)* — **Zero-copy GPU-ready конвейер ассетов `.gpk` v1 (`gera-assets`)**: 64-байтово выровненный `AlignedBuffer` без `unsafe`, детерминированный `GpkBuilder` с предвычисленными meshlets 64v/126t, SHA-256 целостность, встроенный JSON `PackManifest`, `AssetVfs` с приоритетами и loose-override, бюджетный `AssetStreamQueue`, CLI `gera pack` / `gera pack --inspect` / `gera bench --assets`, MCP `gera_pack`.
- **Этап 11** *(28.12.2026)* — **Скелетная анимация (`gera-anim`) и AI-native UI (`gera-ui`)**: SoA-скелет с топологическим порядком, ACL Smallest-Three квантование кватернионов (8 байт `Pod`), детерминированное сэмплирование по тику, линейный и аддитивный блендинг, CPU LBS/DQS + WGSL GPU compute skinning (`wgpu 30`), запекание POD-секций `GSK1`/`GAC1` в `.gpk` v1 (`AssetKind::Skeleton`/`AnimClip`), импортер glTF 2.0 `.glb`, а также retained AI-native UI (`gera-ui`) с 2-проходным Flex-layout, AccessKit-подобным `UiSnapshot` JSON, 64-байтным `UiQuad` и headless PNG-растеризатором. CLI `gera anim` / `gera ui` / `gera bench --anim --ui`, MCP `gera_anim_inspect` / `gera_ui_snapshot`.
- **Этап 12** *(28.12.2026)* — **Навигация (`gera-nav`) и Visibility Buffer / DDGI (`gera-render`)**: heightfield-навмеш из `.gpk`, детерминированный A* + funnel/string-pulling, ORCA/RVO2 избегание, `R32Uint` Visibility Buffer (PVP) + октаэдрический DDGI + pure-Rust SSIM/PSNR, 12 MCP-инструментов.
- **Этап 13** *(29.12.2026)* — **Хот-релоад, детерминированный скриптинг (`gera-script`) и виртуальная геометрия**: транзакционное обновление сцен, UI, скриптов и .gpk на границе тика, регистровая ВМ Q32.32 с топливом, DAG кластерных LOD и стриминг страниц поверх Visibility Buffer, 15 MCP-инструментов.
- **Этап 14** *(29.12.2026)* — **Единый рантайм, live-инспекция и GPU-культинг виртуальной геометрии**: скрипты, hot-reload и XPBD в одном GeraApp, сетевой rollback, контрольные точки, трассировка и пауза через MCP, запечённые DAG кластеров в .gpk, асинхронная загрузка и двухпроходное WGSL-отсечение.
  - **Этап 15** *(30.12.2026)* — **Полностью GPU-driven виртуальный рендер и игровой персонаж**: Hi-Z на GPU, GPU-отсечение подаёт косвенные аргументы прямо в растр Visibility Buffer (0 байт readback в кадре), стриминг страниц DAG по GPU-обратной связи с единым бюджетом, детерминированный контроллер-капсула + анимационный граф + XPBD-ragdoll (`gera-character`) в едином rollback, бинарные точки GCP1 со звуком, реплеи GRP1, поздний вход по UDP (GLJ1/GFR1/GNK1), 24 MCP-инструмента.
  - **Этап 16** *(30.12.2026)* — **GPU-выбор LOD, реальный открытый мир и сетевой персонаж**: LOD-срез DAG выбирается на GPU поуровневым обходом BVH групп (0 несовпадений с CPU-эталоном, без CPU-списка кандидатов), сжатые страницы .gpk читаются с диска по GPU-обратной связи в бюджете памяти, тайлы с Floating Origin на 1e7 м, ragdoll из твёрдых тел со swing/twist и записью позы, IK стоп, толкание тел, два сетевых персонажа по сети с 10 % потерь (ChaCha20-Poly1305, задержка ввода по RTT, интерполяция, ресинк) без рассинхронизации, 28 MCP-инструментов.
- **Следующий этап:** **Этап 17** — реальная сеть (X25519, UDP с потерями, 4+ игрока), открытый мир с реальными ассетами и асинхронным I/O, ragdoll ↔ динамика (план — `spec/02-roadmap.md`).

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
├── Cargo.toml                         # Cargo workspace (v0.2.0, 22 crates, Rust Edition 2024, 0 Bevy deps, unsafe_code=forbid)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-math/                     # Слой 1: SIMD-математика поверх glam, f64 WorldPos, Transform, Aabb, Ray, Frustum
│   ├── gera-jobs/                     # Слой 1: zero-dependency lock-free chunk work-stealing JobPool + DeterministicSingleThread
│   ├── gera-ecs/                      # Слой 1: SoA ECS (EntityId, SparseSet<T>, TagSet, Resources, CommandBuffer, staged DAG + параллельные ExecutionWave)
│   ├── gera-physics/                  # Слой 2: детерминированная SoA XPBD-физика (AABB/Sphere/Capsule/OBB, SpatialHash & BVH, raycast, state_hash); контроллер-капсула step_character и XPBD-ragdoll (Этап 15)
│   ├── gera-stream/                   # Слой 2: 64-битный чанковый стриминг мира (WorldPos, Floating Origin, гистерезис, LOD-кольца, StreamSummary)
│   ├── gera-schema/                   # Слой 2: декларативные схемы, парсер селекторов, JSON Schema Draft 2020-12, валидатор
│   ├── gera-core/                     # Слой 2: детерминированный рантайм GeraApp поверх gera-ecs, FixedClock, WorldRng, механики, чекпоинты; AppExtension и единый хэш; бинарные точки GCP1 и реплеи GRP1
│   ├── gera-scene/                    # Слой 3: AABB-размещение (on_top_of/next_to/inside), префабы, патчи, загрузчик SceneSpec
│   ├── gera-inspect/                  # Слой 3: delta-first GeraInspector, Spatial Contact Graph, JSON-RPC 2.0 сервер
│   ├── gera-render/                   # Слой 3: GPU-driven AAA рендер (wgpu 30): RenderGraph, meshlets 64v/126t, CSM, compute frustum/Hi-Z culling, indirect PBR; запечённые DAG, асинхронный стриминг, двухпроходное отсечение кластеров; GPU Hi-Z, косвенный растр VisBuffer и стриминг по GPU-обратной связи (gpu_driven, Этап 15)
│   ├── gera-headless/                 # Слой 3: автономный offscreen-рендерер поверх gera-render (single + 4-view quad PNG + JSON manifest с RenderStats)
│   ├── gera-test/                     # Слой 4: раннер .test.json, --randomize-schedule, pure-Rust Golden PNG diff (MAE/RMSE/PSNR/SSIM)
│   ├── gera-sculta/                   # Слой 2: внешний CLI-мост к Sculta (без GPL-линковки), SHA-256 кэш .glb, zero-unsafe GLB 2.0 декодер, реестр моделей
│   ├── gera-audio/                    # Слой 2: детерминированный headless процедурный аудио-движок (SoA-голоса, DSP-рецепты, шины, ducking, лимитер, 3D, WAV, AudioInspection; бинарное состояние GAU1)
│   ├── gera-net/                      # Слой 3: детерминированный мультиплеер (bit-level delta, prediction, rollback/reconciliation, interest management, simulated & UDP transport); GRB1 rollback единого рантайма; поздний вход GLJ1, фрагментация GFR1/GNK1, ввод GIN1 (session)
│   ├── gera-mcp/                      # Слой 4: AI-native MCP-сервер (JSON-RPC 2.0 over stdio, 24 инструмента, fused gera_step_observe_render)
│   ├── gera-assets/                   # Слой 2: zero-copy GPU-ready `.gpk` v1 (AlignedBuffer 64 B, GpkBuilder, GpkArchive, AssetVfs, AssetStreamQueue); AssetKind::ClusterDag
│   ├── gera-anim/                     # Слой 2: SoA скелетная анимация (PackedQuat, tick-sampling, blending, CPU/WGSL GPU skinning, .gpk/.glb); анимационный граф AnimGraph
│   ├── gera-character/                # Слой 3: детерминированный персонаж — CharacterRuntime (AppExtension): контроллер + анимационный граф + ragdoll, демо-сценарий, GCH1
│   ├── gera-ui/                       # Слой 3: AI-native retained UI (JSON/schemars, 2-pass Flex layout, UiSnapshot, POD UiQuad, PNG rasterizer)
│   ├── gera-nav/                      # Слой 3: детерминированный навмеш, A* + funnel, ORCA
│   ├── gera-script/                   # Слой 3: декларативные скрипты, детерминированная ВМ Q32.32 и HotRuntime; UnifiedScripts, трассировка, файловые контрольные точки
│   └── gera-cli/                      # Слой 4: единый CLI `gera` (включая `gera bench`, `gera render`, `gera pack`, `gera anim` и `gera ui`)
├── schemas/                           # Экспортированные Draft 2020-12 JSON Schema (project, scene, test, script, reload, unified, unified-save, live, rollback, cluster-dag)
├── examples/                          # Эталонные сцены и .test.json тесты
├── research/                          # Исследования (включая 06–16)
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
# 1. Прогнать все тесты (163 теста + 1 ignored, 23 крейта)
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


---

## Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`)

### `gera-net`
- **Битовая дельта-компрессия**: `BitWriter`/`BitReader`, квантование позиций (22 бит), углов (16 бит), скоростей (18 бит), 96-битный `PacketHeader` (`tick`, `seq`, `ack`, `ack_bits`), per-client `baseline_tick`.
- **Транспорт (`NetTransport`)**: детерминированный `SimulatedNetwork`/`InMemoryTransport` (`rand_chacha`, latency/jitter/loss/duplication/reordering) и неблокирующий `UdpTransport` (`std::net::UdpSocket`).
- **Синхронизация**: авторитативный `NetServer` + chunk-based `InterestManager`, предсказывающий `NetClient` с кольцевым буфером rollback/reconciliation и `SnapshotInterpolator`, верификация по FNV-1a `world_state_hash`.

### `gera-mcp` (MCP `2025-06-18` / `2025-11-25` over stdio)
Запуск: `gera mcp` (newline-delimited JSON-RPC 2.0, методы `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`).

| MCP-инструмент | Назначение |
|---|---|
| `gera_validate` | Статическая валидация сцены/проекта/теста (путь или inline JSON). |
| `gera_load_scene` | Загрузка сцены в именованную сессию `session_id`. |
| `gera_step_observe_render` | **Fused 1-turn примитив**: вводы + N тиков + компактный ECS-дифф + контакты/аудио + `state_hash` + опциональный headless PNG. |
| `gera_inspect` | Детальная инспекция сущностей по селектору, контактов, аудио и Spatial Contact Graph. |
| `gera_test` | Запуск `.test.json` (в том числе с `net_clients`). |
| `gera_net_sim` | Детерминированная мультиплеер-симуляция (1 сервер + N клиентов, latency/jitter/loss/budget). |
| `gera_bench` | Встроенный бенчмарк SoA ECS + сетевых дельта-снапшотов и rollback. |
| `gera_script` | Компиляция и выполнение детерминированного скрипта; script_hash, состояние и ошибки узлов. |
| `gera_hot_reload` | Hot-reload сцен, UI, скриптов и .gpk-оверлеев, в том числе в живой сессии. |
| `gera_virtual_geometry` | DAG кластерных LOD, бюджет треугольников, стриминг и рендер через Visibility Buffer. |
| `gera_unified` | Единая симуляция со скриптами, XPBD и проверкой сетевого rollback. |
| `gera_live` | Живая сессия: start, pause, step, resume, breakpoints, input, reload, assets, trace, checkpoint, restore, save, load, close. |
| `gera_live_assets` | Поколения ассетов, история версий и журнал hot-reload. |
| `gera_live_trace` | Трассировка инструкций и эффектов скриптов с фильтрами и пагинацией. |
| `gera_clusters` | Запекание DAG в .gpk, инспекция и сравнение GPU/CPU-отсечения. |

### Новые CLI-команды (Этап 9)
```bash
# Мультиплеерная верификация теста (1 сервер + 2 клиента, эмуляция latency/loss)
gera test examples/bench_coop_arena/scene.test.json --net-clients 2 --net-latency-ticks 3 --net-loss-pct 10

# Запуск AI-native MCP-сервера поверх stdio
gera mcp

# Полный или только сетевой бенчмарк
gera bench
gera bench --net
```

### Эталонные мини-проекты-бенчмарки для ИИ-агентов
1. **`examples/bench_coop_arena/`** — 2-игроковая кооперативная арена с контактами, пространственными SFX и проверкой `--net-clients 2`.
2. **`examples/bench_physics_tower/`** — 3-ярусная башня с падающим/летящим `striker`, headless PBR+CSM PNG и 1-turn MCP-циклом `gera_step_observe_render`.

### Замеры производительности (Release, Этап 9)
- **ECS SoA 100k сущностей**: `iter_mut` **161.98 мкс/тик** (`617.4M/с`), `despawn` **1.63 мс** (`61.3M/с`).
- **Физика 1 000 тел (60 Гц, 4 подшага)**: `SpatialHash` **1.36 мс/тик**, побитовый детерминизм (`0x6ccf3651e8590cf1`).
- **Мультиплеер `gera-net`**: **98 553 дельта-снапшотов/с** (`10.15 мкс`/снапшот, сжатие **19.93×** на 100 сущностях / 10 движущихся), **92.66 байт/тик/клиент** (1 сервер + 4 клиента при 5% потерь и latency 3 тика, `sim_converged=true`).
- **Вес и чистота**: **0** пакетов Bevy в `Cargo.lock` (160 пакетов), release-бинарник **16.49 МБ**, **98 тестов зелёные**, **0 предупреждений clippy**, **все этапы 1–9 завершены ✅**.

---


## Zero-copy ассеты `.gpk` v1 (`gera-assets`, Этап 10)

- **Формат `.gpk` v1**: заголовок `GpkHeader` (80 байт, magic `GPK1`, version 1, `content_sha256`), таблица `GpkTocEntry` (144 байта на ассет), встроенный JSON `PackManifest` (имена, `asset_id` FNV-1a, kind, sha256, счётчики вершин/индексов/meshlets, PBR-материалы, метаданные сцены, граф зависимостей) и 64-байтово выровненные секции: вершины `PbrVertex` (48 Б), индексы `u32`, meshlets 64v/126t, meshlet vertices/triangles.
- **Компиляция**: `compile_scene_to_gpk` запекает сцену, материалы, аудио-рецепты, примитивы и Sculta/GLB-модели; повторная компиляция даёт побитово идентичный файл.
- **Чтение**: `GpkArchive::from_file` копирует файл один раз в `AlignedBuffer` и проверяет SHA-256; `mesh_view(id_or_name)` возвращает `&[PbrVertex]`, `&[u32]`, `&[Meshlet]` прямо из буфера (0 аллокаций, 0 копий).
- **VFS**: `AssetVfs` — несколько `.gpk` с приоритетами + loose-каталог для dev hot-override; `AssetStreamQueue` — детерминированный бюджет загрузки на тик.

```bash
# Скомпилировать сцену в .gpk (JSON-отчёт: output, bytes, sha256, asset_count, mesh_count, total_meshlets, compile_ms)
./target/release/gera pack examples/sculta_audio_demo/scene.json -o /tmp/scene.gpk

# Проверить SHA-256 и вывести JSON-манифест + load_ms
./target/release/gera pack --inspect /tmp/scene.gpk

# Бенчмарк ассетов (секция assets_gpk есть и в общем отчёте gera bench)
./target/release/gera bench --assets
```

MCP: инструмент `gera_pack` с `mode: "compile"` (`path`, опционально `output`) или `mode: "inspect"` (`path` к `.gpk`).

### Замеры (Release, Этап 10, `examples/sculta_audio_demo/scene.json`)
- `.gpk`: **55 808 байт**, 10 ассетов, 4 меша, 636 вершин, 13 meshlets; компиляция **0.751 мс**.
- Zero-copy загрузка `.gpk`: **0.236 мс** из файла (бюджет < 1 мс ✅), **0.232 мс** из памяти; `mesh_view` **76.2 нс**.
- Холодное GLB decode + `build_meshlets`: **0.140 мс** (отношение к загрузке `.gpk` **0.59×**; `mesh_view` быстрее холодного пути в **1839×**).
- Побитовый детерминизм: `sha256sum` = `e82f3cb9d02d109e1d6d4d914832cb7b152d0e1f3393b34d5808d96d7aa5cbdc` для двух независимых сборок.
- 107 тестов зелёные, 0 предупреждений clippy, 0 пакетов Bevy, 161 пакет в `Cargo.lock`, release-бинарник 16.73 МБ.

## Скелетная анимация (`gera-anim`) и AI-native UI (`gera-ui`, Этап 11)

- **`gera-anim`** — SoA-скелеты (`parents[i] < i`), квантование кватернионов Smallest-Three (`PackedQuat`, 8 байт `Pod`) и `PackedVec3`, детерминированное сэмплирование по тику, линейный и аддитивный блендинг, CPU-эталон LBS и Dual Quaternion Skinning (DQS), **WGSL GPU compute skinning** (`shaders/skinning.wgsl`, `@compute @workgroup_size(64)`), запекание POD-секций (`GSK1`/`GAC1`) в `.gpk` v1 без поломки совместимости, zero-unsafe импорт `skins`/`animations` из `.glb`.
- **`gera-ui`** — декларативный JSON-формат (`UiTreeSpec`) с Draft 2020-12 JSON Schema (`schemars`), zero-dependency детерминированный 2-проходный Flex-layout (вдохновлённый Clay и Taffy), retained-арена `UiTree` с `hit_test` и AccessKit-подобным `UiSnapshot`, 64-байтный POD `UiQuad` для `gera-render` и детерминированный headless RGBA8/PNG-растеризатор со встроенным 5×7 шрифтом.

```bash
# Инспекция детерминированной позы + блендинг и запекание скелета/клипов в .gpk
cargo run --release -p gera-cli -- anim --inspect --joints 16 --tick 23 --blend-weight 0.35 --gpk-out /tmp/hero_anim.gpk

# JSON-снапшот UI-дерева и детерминированная растеризация HUD в PNG
cargo run --release -p gera-cli -- ui examples/anim_ui_demo/hud.ui.json --snapshot --png /tmp/hero_hud.png

# Декларативный интеграционный тест с ассертами anim_pose_deterministic и ui_snapshot_valid
cargo run --release -p gera-cli -- test examples/anim_ui_demo/scene.test.json --json

# Бенчмарки анимации и UI (секции anim и ui также входят в общий gera bench)
cargo run --release -p gera-cli -- bench --anim
cargo run --release -p gera-cli -- bench --ui
```

- MCP-сервер (`gera mcp`) теперь экспортирует **10 инструментов**, включая `gera_anim_inspect` и `gera_ui_snapshot`.

### Замеры (Release, Этап 11)
- **`gera-anim` (64 кости, 10 000 вершин):** сэмплирование 2 клипов + линейный и аддитивный блендинг — **12.75 мкс**; CPU LBS скиннинг — **114.94 мкс** (**87.00 млн вершин/с**); GPU compute WGSL скиннинг (`llvmpipe`) — **0.750 мс** (макс. ошибка vs CPU **9.54e-7**); сжатие ключей **1.67×**; `.gpk` (64 кости + 2 клипа) — **30 976 байт**.
- **`gera-ui` (257 узлов, 240 квадов):** 2-проходный Flex-layout — **11.56 мкс** (**0.0116 мс**); сборка `UiQuad` — **2.63 мкс**; headless-растеризация HUD 640×360 в RGBA8 — **6.32 мс**.
- **Побитовый детерминизм:** `pose_hash` = `b934cb0e2d50ea42`, `layout_hash` = `25e118cda3596021`, идентичные `sha256sum` для повторных сборок `.gpk` (`6f945171af82b0dbfc0f353cf7817c203b3ca09cb649f6df03bf2da2136a1e9f`) и UI PNG (`5473101194bdcf8574b1423f1d318e2760d8c4c19968a396f7a415d08043262f`).
- **116 тестов зелёные**, **0 предупреждений clippy**, **0 пакетов Bevy**, **163 пакета** в `Cargo.lock` (0 новых внешних зависимостей), release-бинарник **17.84 МБ**.

## Навигация (`gera-nav`) и Visibility Buffer / DDGI (Этап 12)

- **`gera-nav`** — детерминированный 2.5D heightfield-навмеш (`NavMesh`) из треугольников, zero-copy `.gpk` (`build_from_gpk`) или инстансов сцены; параметры агента (`radius`, `height`, `max_slope_deg`, `step_height`, `cell_size`); 8-связный A* с побитовым tie-break + funnel/string-pulling; SoA ORCA/RVO2 локальное избегание (`CrowdSim`); запекание POD-секции `GNV1` в `.gpk` (`AssetKind::NavMesh = 8`); JSON Schema (`schemars`).
- **Visibility Buffer + DDGI (`gera-render`)** — `R32Uint` Visibility Buffer с Programmable Vertex Pulling (`shaders/visbuffer.wgsl`, 100% паритет Vulkan / Lavapipe без 64-bit атомиков и `SHADER_PRIMITIVE_INDEX`); отложенный fullscreen resolve (`shaders/vis_resolve.wgsl`) с аналитическими перспективно-корректными барицентриками, Cook-Torrance PBR, 3×3 PCF CSM и 3D-сеткой октаэдрических зондов DDGI (`ddgi.rs`, Chebyshev visibility, классификация активных зондов); pure-Rust метрики SSIM/PSNR (`image_metrics.rs`).

```bash
# Построить навмеш, проложить сглаженный путь, прогнать ORCA-толпу и запечь в .gpk
cargo run --release -p gera-cli -- nav --path --start -7,0,0 --goal 7,0,0 --crowd-agents 16 --gpk-out /tmp/arena_nav.gpk

# Headless-рендер Visibility Buffer + DDGI и сверка с эталонным PNG (SSIM/PSNR)
cargo run --release -p gera-cli -- render examples/nav_gi_demo/scene.json --visbuffer --ddgi --width 320 --height 240 \
  --out /tmp/vis_out.png --reference examples/nav_gi_demo/reference_visbuffer_ddgi.png

# Интеграционный тест Этапа 12 (nav_path_deterministic + image_matches_reference)
cargo run --release -p gera-cli -- test examples/nav_gi_demo/scene.test.json --json

# Бенчмарки навигации и Visibility Buffer + DDGI
cargo run --release -p gera-cli -- bench --nav
cargo run --release -p gera-cli -- bench --visbuffer
```

- На Этапе 12 MCP-сервер (`gera mcp`) экспортировал **12 инструментов**, включая `gera_nav_path` и `gera_render_visbuffer`.

### Замеры (Release, Этап 12)
- **`gera-nav`:** построение навмеша (6 400 ячеек, 6 104 проходимых) — **0.465 мс**; A* + funnel — **256.55 мкс/запрос** (**3 898 запросов/с**); ORCA 64 агента — **34.97 мкс/тик**; `.gpk` (`GNV1`) — **45 760 байт**.
- **Visibility Buffer + DDGI (`llvmpipe`, 640×360, 48 зондов / 44 активных):** обновление DDGI — **2.714 мс**, GPU-кадр — **12.500 мс**, итоговый кадр — **15.233 мс**.
- **Побитовый детерминизм:** `navmesh_hash` = `2f42dbcb5bb707eb`, `path_hash` = `027ee2d610dc6424`, `ddgi_hash` = `99a9112772593a32`, эталонный PNG 320×240 (`SSIM = 1.000000`, `PSNR = inf`, SHA-256 `34f17c42c1440e22b3dc94a73d0350fbdb732b45f2c221e11ed0af1e9875d0b1`).
- **121 тест зелёный**, **0 предупреждений clippy**, **0 пакетов Bevy**, **164 пакета** в `Cargo.lock` (**0 новых внешних зависимостей**), release-бинарник **18.44 МБ**.

## Хот-релоад, детерминированный скриптинг (gera-script) и виртуальная геометрия (Этап 13)

### Скриптинг (crates/gera-script)

- Скрипт — JSON-граф именованных выражений (`nodes`) и список операторов (`body`); схема `schemas/script.schema.json` (Draft 2020-12). Компилятор создаёт регистровый байткод; `--disasm` выводит его в JSON.
- Выражения: константы, номер тика, чтение полей ECS текущей или другой сущности, состояние скрипта, арифметика и сравнения, `select`, сумма и число событий, детерминированный `random`, подсчёт сущностей по тегу. Операторы: `write`, `set_state`, `emit`, `if`, `repeat`, `while`.
- Арифметика — Q32.32 (i64). `fuel_per_entity` (по умолчанию 10 000) и `fuel_per_tick` (по умолчанию 1 000 000) ограничивают исполнение. При ошибке изменения запуска скрипта откатываются; ошибка содержит код, узел, сущность, тик и подсказку.
- `capabilities` явно перечисляет разрешённые поля чтения и записи, отправляемые и принимаемые события и теги. `script_hash` — FNV-1a 64 скомпилированной программы.

### Хот-релоад (gera-assets, HotRuntime)

- `AssetVfs::enable_hot_reload` включает поколения ассетов. Очередь поддерживает замену, удаление и сброс ассета, а также установку и удаление `.gpk`-оверлея.
- Транзакции применяются перед указанным тиком в порядке (tick, order, sequence). Некорректная транзакция отклоняется целиком; для каждого ассета хранятся до 8 версий. Журнал содержит `reload_hash`, текущее содержимое описывает `content_hash`.
- `--policy` preserve сохраняет накопленное состояние симуляции (по умолчанию); `--policy` reset начинает симуляцию заново с новыми данными. Текст UI поддерживает подстановки {player:score}, `{player:position.x}` и {tick}.
- Сценарий описан в `schemas/reload.schema.json`. Обычный режим AssetVfs без включения hot-reload работает как прежде.

### Виртуальная геометрия (gera-render::virtual_geometry)

- `ClusterDag::build` строит DAG поверх существующих meshlets: группы соседних кластеров упрощаются QEM с закреплением границ, ошибка монотонно растёт к корню.
- `select_lod` выбирает разрез для всех экземпляров по экранной ошибке (`--lod-error`, пиксели) в пределах общего бюджета кадра (`--tri-budget`). Если бюджет меньше корневой геометрии, команда завершается ошибкой.
- Страницы кластеров имеют контрольные суммы и хранятся в памяти или в файле. Корни закреплены в кеше; остальные страницы загружаются от грубых к детальным и вытесняются по LRU. `--vg-memory-kib` задаёт лимит резидентного кеша (по умолчанию 65 536 КиБ), `--vg-distance` меняет расстояние камеры, `--vg-mesh` выбирает меш из `.gpk`.
- Выбранный разрез рендерится через Visibility Buffer; `lod_hash` фиксирует выбранные кластеры.

### Команды

```bash
# Скомпилировать скрипт и выполнить 20 детерминированных тиков
cargo run --release -p gera-cli -- script examples/hotreload_script_vg_demo/player.script.json --scene examples/hotreload_script_vg_demo/scene.json --ticks 20 --disasm

# Hot-reload по расписанию тиков с двойным запуском
cargo run --release -p gera-cli -- reload examples/hotreload_script_vg_demo/reload.json --verify
cargo run --release -p gera-cli -- reload --policy reset --verify

# Наблюдать отдельную копию каталога (scene.json, hud.ui.json, *.script.json, patch.gpk)
mkdir -p /tmp/gera-watch
cp examples/hotreload_script_vg_demo/{scene.json,hud.ui.json,player.script.json} /tmp/gera-watch/
cargo run --release -p gera-cli -- reload --watch /tmp/gera-watch --ticks 600 --interval-ms 100

# Виртуальная геометрия через Visibility Buffer (headless Vulkan / llvmpipe)
cargo run --release -p gera-cli -- render demo --virtual-geometry --tri-budget 3000 --lod-error 1 --width 640 --height 360 --out /tmp/gera-vg.png
cargo run --release -p gera-cli -- render examples/hotreload_script_vg_demo/geometry.scene.json --virtual-geometry --tri-budget 4000 --vis-mode meshlet_id --out /tmp/gera-vg-scene.png

# Декларативный интеграционный тест и экспорт схем
cargo run --release -p gera-cli -- test examples/hotreload_script_vg_demo/demo.test.json
cargo run --release -p gera-cli -- schema-export --out-dir schemas

# Отдельные бенчмарки (эти же секции входят в полный gera bench)
cargo run --release -p gera-cli -- bench --script
cargo run --release -p gera-cli -- bench --hot-reload
cargo run --release -p gera-cli -- bench --virtual-geometry
```

### MCP, тесты и пример

- MCP-сервер теперь экспортирует **15 инструментов**. Новые: `gera_script`, `gera_hot_reload` (однократный запуск или живая сессия: `start`, `queue`, `step`, `inspect`, `close`), `gera_virtual_geometry` (`analyze_only` для выбора разреза без рендера).
- Декларативные ассерты gera-test: `script_deterministic`, `hot_reload_deterministic`, `virtual_geometry_budget`.
- Пример `examples/hotreload_script_vg_demo/`: на тике 5 меняются сцена и UI, на тике 10 `.gpk`-оверлей заменяет скрипт, на тике 12 некорректная сцена отклоняется, на тике 17 оверлей удаляется.

### Замеры (Release, Этап 13)

- **Скрипт:** компиляция демо — **38.78 мкс**; 1 000 сущностей — **4.343 мс/тик**; 230 000 единиц топлива за 10 тиков, **5.30 млн инструкций/с**.
- **Hot-reload:** применение изменения сцены в AssetVfs — **18.53 мкс** (медиана 100 замен); полный встроенный сценарий из 20 тиков — **0.695 мс**.
- **DAG:** сфера 16 384 треугольника (16 128 невырожденных) → **565 кластеров, 9 уровней, 142 страницы**, корень **80 треугольников**; построение — **103.06 мс**. Кадры ниже: три сферы, исходно 49 152 треугольника, 640×360, llvmpipe (LLVM 19.1.7). Первая таблица — порог 1 пиксель, вторая — порог 0.

| Положение камеры Z | Треугольники | Выбор разреза, мкс | `lod_hash` |
|---:|---:|---:|---|
| 4 | 21 986 | 25.59 | a4afd7dea69bcce1 |
| 7 | 14 796 | 19.77 | 84e871562fcb3518 |
| 15 | 9 558 | 14.67 | 9267f34a5a6e73be |
| 40 | 6 764 | 11.14 | b9c7842c76fc6f1c |
| 120 | 486 | 2.67 | 7f0316c57fe1aad5 |

| Бюджет треугольников | Отрендерено треугольников | Кластеры | Кадр, мс (медиана) | Резидентные страницы | `lod_hash` |
|---:|---:|---:|---:|---:|---|
| 1 000 | 950 | 19 | 3.837 | 8 | a4dd9a123da28f47 |
| 4 000 | 3 992 | 81 | 6.729 | 23 | 2f323b558a68a906 |
| 12 000 | 11 990 | 203 | 10.959 | 52 | 9722cdde76a280c0 |
| 60 000 | 48 384 | 801 | 27.070 | 142 | 813aa7bf6b2dc02c |

- **Побитовый детерминизм:** два независимых release-запуска дали идентичные по cmp и sha256sum JSON скрипта с дизассемблированием, JSON hot-reload и PNG 320×240 (`lod_hash` = 26381c90d1a881cc, SHA-256 PNG 0ed022f5bad445000a24cc64593093f8bbc6e8af3488cdad96edc975694b297d). Встроенный сценарий: `reload_hash` = f4790fdab93bfd12, `state_hash` = 9da5f6c745af5783.
- **137 тестов зелёные** (+16 к Этапу 12), **0 предупреждений clippy**, **15 MCP-инструментов**, **0 пакетов Bevy**, **165 пакетов** в `Cargo.lock` (**0 новых внешних зависимостей**), release-бинарник **21.31 МБ** (22 342 672 байта).

## Единый рантайм, live-инспекция и запечённые кластеры (Этап 14)

### Архитектура
- `gera-core`: `AppExtension` подключает расширение к расписанию `GeraApp`. В едином режиме тик выполняет ввод, hot-reload и скрипты, затем XPBD-физику. Прежний режим без расширения не изменился.
- `gera-script`: `UnifiedScripts::create_app` / `UnifiedScripts::attach`. Скрипты читают и меняют положение, вращение, масштаб, скорость, импульсы и числовые компоненты, читают `contacts` и `input.<действие>`. Ошибка скрипта отменяет весь скриптовый этап тика.
- `gera-physics`: отдельные множители гравитации, `lock_rotation` и обнаружение контактов покоя.
- `gera-net::rollback`: `RollbackServer` и `RollbackClient` передают пакеты GRB1; клиент восстанавливает контрольную точку при неверном предсказании и проверяет хэш каждого подтверждённого тика.
- `gera-assets` и `gera-render`: `AssetKind::ClusterDag = 9` хранит DAG в секции GCD1 контейнера .gpk v1. Старые архивы остаются читаемыми. `AsyncGeometryStreamer` читает страницы в рабочем потоке. `GpuClusterCuller` выполняет два прохода WGSL; `cull_clusters_cpu` — детерминированный эталон.
- `gera-test`: живые сессии и ассерты `unified_rollback_deterministic`, `cluster_culling_conservative`.

### Команды
```bash
# Скрипты + физика + hot-reload; сервер и клиент через сеть с потерями
gera unified examples/unified_runtime_demo/scenario.json --summary

# Локальная контрольная точка и продолжение с неё
gera unified examples/unified_runtime_demo/scenario.json --ticks 40 --save /tmp/gera-save.json
gera unified --load /tmp/gera-save.json --ticks 90 --summary

# Трассировка, поколения ассетов, наблюдение за каталогом
gera unified --trace instructions --trace-limit 50 --assets
gera unified --watch examples/unified_runtime_demo --ticks 10

# Пошаговая live-сессия (JSONL или короткие команды: step 5, resume 10, pause)
gera live --commands examples/unified_runtime_demo/live.jsonl --break-event jumped

# Запекание DAG, инспекция без перестроения, GPU-отсечение
gera clusters bake --out /tmp/geometry.gpk
gera clusters bake examples/hotreload_script_vg_demo/geometry.scene.json --out /tmp/scene-geometry.gpk
gera clusters inspect examples/unified_runtime_demo/geometry.gpk
gera clusters cull examples/unified_runtime_demo/geometry.gpk --backend gpu --out-png /tmp/geometry.png

gera test examples/unified_runtime_demo/demo.test.json --json
gera bench --unified
gera schema-export --out-dir schemas
```

`gera clusters bake` принимает .gpk или сцену и сохраняет все исходные ассеты; ограничить запекание одним мешем можно параметром `--mesh`. `gera render` с виртуальной геометрией использует запечённый DAG, если открыт такой .gpk без сцены; старые меши по-прежнему преобразуются в DAG при загрузке.
Схемы новых форматов: `schemas/unified.schema.json`, `schemas/unified-save.schema.json`, `schemas/live.schema.json`, `schemas/rollback.schema.json`, `schemas/cluster-dag.schema.json`.

### Live-сессия
Сессия начинается на паузе. `step` выполняет заданное число тиков и оставляет паузу; `resume` выполняет до заданного бюджета тиков. Точка останова по тику, событию, узлу скрипта или ошибке останавливает выполнение после соответствующего тика. Буфер трассировки ограничен.

### Замеры (Release, Этап 14)
- **144 теста зелёные** (+7 к Этапу 13), **0 предупреждений clippy**, **20 MCP-инструментов**, **0 пакетов Bevy**, **165 пакетов** в Cargo.lock (**0 новых внешних зависимостей**), release-бинарник **25.13 МБ** (26 347 080 байт). Демо examples/unified_runtime_demo/demo.test.json — **PASS (2/2 ассерта)**.

GPU — llvmpipe (LLVM 19.1.7); время GPU включает передачу данных и обратное чтение.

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

Двойной независимый запуск дал одинаковый SHA-256 `9d97254ecacda92df0d36fb32aec5b3f4b7a97402090075512a7ced907bec58a`.

### Ограничения

- Файловая контрольная точка сохраняет мир, генератор случайных чисел, скрипты и ассеты, но не состояние аудиодвижка (при загрузке аудио инициализируется заново). Полное аудио сохраняется только в контрольной точке в памяти.
- Сетевой единый rollback реализован в GRB1 (RollbackServer / RollbackClient) и проверяется через симулированную сеть. Прежний протокол NetServer / NetClient остался для совместимости.
- GPU-отсечение возвращает результат на CPU через readback; его косвенные аргументы пока не передаются напрямую в растеризацию Visibility Buffer. Пирамида Hi-Z строится на CPU. В CLI и MCP для проверки используются синтетические буферы глубины.
- Автоматическое использование запечённого DAG существующим рендером поддерживается для .gpk с мешами; упакованная сцена внутри .gpk по-прежнему строится из описания сцены.

## GPU-driven кадр, игровой персонаж, бинарные точки и поздний вход (Этап 15)

### Архитектура
- **`gera-render::gpu_driven`** — кадр без обязательного чтения GPU→CPU. `GpuDrivenInput::from_selection` превращает LOD-разрез (`select_lod`) в кандидатов и общий пул геометрии (одна копия на пару ассет/кластер). `GpuDrivenScene::frame` записывает в один encoder: `cs_reset` → `cs_early` (фрустум + Hi-Z прошлого кадра) → `draw_indirect` early → построение Hi-Z (`hiz_build.wgsl`) → `cs_prepare_late` → копия аргументов dispatch в отдельный INDIRECT-буфер → `cs_late` (`dispatch_workgroups_indirect`) → `draw_indirect` late → Hi-Z для следующего кадра. Растр `ClusterVisRaster` (`cluster_raster.wgsl`) — один `draw_indirect` с 128×3 вершинами на кластер, идентификатор VisBuffer `((candidate+1)<<7)|tri`. В режиме `validate` читаются все промежуточные буферы и сравниваются с `cull_clusters_cpu` и `DepthPyramid`; в рабочем режиме чтения нет, обратная связь стриминга — асинхронная.
- **`virtual_geometry::feedback`** — GPU пишет `atomicMax` битов f32-приоритета в слот страницы (`PageSlots`), `decode_feedback` даёт упорядоченные `PageRequest`, `GeometryStreamer::stream_feedback` разворачивает зависимости, сортирует по приоритету (грубые уровни раньше), режет на пакеты нескольких DAG (`FeedbackStreamConfig`) и держит единый бюджет памяти, вытесняя по (приоритет, last_used).
- **`gera-physics`** — `step_character` (`CharacterConfig`, `CharacterState`, `CharacterInput`, `CharacterStepReport`): подшаги со скольжением, max slope, автоподъём на ступень, вертикальная проба опоры без бокового выталкивания, опора на кромке коробки, прилипание, прыжок, управление в воздухе. `Ragdoll` — XPBD-частицы суставов (`JointKind::BallSocket`, `DistanceRange`), столкновения со статикой, трение, демпфирование, `state_hash`.
- **`gera-anim::graph`** — `AnimGraphSpec` (JSON Schema): параметры, состояния (`clip`, `blend1d`, `external`), переходы с условиями и длительностью затухания; время состояния — целые 1/1000 тика, поэтому граф побитно детерминирован. `default_character_graph()`: idle ↔ locomotion (бленд wave→walk по скорости) ↔ jump ↔ ragdoll.
- **`gera-character`** — `CharacterRuntime` подключается через `CharacterRuntime::attach(&mut app, config)`. Каждый тик: статический мир из нединамических сущностей (кешируется по хэшу), ввод `{prefix}.move` (ось [x, z]), `{prefix}.jump`, `{prefix}.ragdoll`, шаг контроллера или ragdoll, параметры графа, хэш позы, синхронизация сущности, события `character.jumped/landed/ragdoll`. Состояние (`CharacterRuntimeState`) входит в `WorldCheckpoint`, бинарную точку (GCH1 внутри GCP1), хэш единого состояния и rollback GRB1. `demo_scenario()` — уровень с полом, ступенью и стеной, 2 персонажа, звук прыжка/падения.
- **`gera-core::binary` / `replay`** — `GeraApp::save_binary_checkpoint` / `restore_binary_checkpoint` (GCP1: LEB128, таблица строк ввода, FNV-1a64-трейлер, аудио GAU1, расширение через `AppExtension::encode_checkpoint`). `ReplayRecorder` → `encode_replay` (GRP1) → `verify_replay` (первый расходящийся тик).
- **`gera-net::session`** — `RollbackServer::late_join_snapshot` → `encode_late_join` (GLJ1) → `FragmentingTransport` (GFR1 по 1100 Б, повтор по GNK1) → `RollbackClient::join` (сверка хэша сразу после восстановления). `run_udp_late_join` — сервер, клиент A с тика 0 (ввод пакетами GIN1) и клиент B с позднего входа на реальных UDP-сокетах 127.0.0.1.
- **`gera-test::phase15`** — общие функции для CLI/MCP и ассерты `gpu_driven_frame`, `character_deterministic`, `replay_verified`, `late_join_synced`.

### Команды
```bash
# GPU-driven кадр большого мира (576 экземпляров), сверка с CPU и PNG VisBuffer
gera gpu-frame --grid 24 --png /tmp/vis.png
gera gpu-frame --schema

# Персонаж: двойной прогон, SHA-256, запись бинарной точки и реплея
gera character --checkpoint-out /tmp/hero.gcp --replay-out /tmp/hero.grp
gera character examples/character_gpu_demo/character.json --runs 3
gera character --print-demo > my_character.json   # шаблон сценария
gera character --schema

# Проверить реплей (ввод + хэш каждого тика)
gera replay /tmp/hero.grp

# Поздний вход по UDP loopback (-1 — без искусственной потери фрагмента)
gera late-join --ticks 240 --join-tick 120 --drop-fragment 1

gera test examples/character_gpu_demo/demo.test.json --json
gera bench --phase15
gera schema-export --out-dir schemas
```
MCP: `gera_gpu_frame`, `gera_character`, `gera_replay`, `gera_late_join` (всего **24 инструмента**). Схемы: `schemas/character.schema.json`, `character-report.schema.json`, `anim-graph.schema.json`, `gpu-frame.schema.json`, `late-join.schema.json` (всего **15**).

### Двоичные форматы
| Сигнатура | Назначение | Содержимое |
|---|---|---|
| GCP1 | контрольная точка мира | конфигурация, часы, RNG, сущности, камеры, свет, механики, ввод, события, аудио GAU1, расширение; FNV-1a64 |
| GAU1 | состояние аудиодвижка | рецепты, шины, голоса (SoA), слушатель, счётчики, `pcm_hash`, последний блок; флаг записи PCM |
| GCH1 | состояние персонажей | контроллер, состояние графа, ragdoll, хэш позы, счётчики |
| GRP1 | реплей | начальная GCP1, ввод (таблица строк), хэш каждого тика |
| GLJ1 | снимок позднего входа | тик, ожидаемый хэш, GCP1; FNV-1a64 |
| GFR1 / GNK1 / GIN1 | транспорт | фрагмент (id, индекс, число) / запрос пропусков / ввод клиента |

### Замеры (Release, Этап 15)
- **163 теста зелёные, 0 упавших, 1 ignored** (+19 к Этапу 14), **0 предупреждений clippy**, **24 MCP-инструмента**, **15 схем**, **0 пакетов Bevy**, **166 пакетов** в Cargo.lock (+1 — локальный `gera-character`, **0 новых внешних зависимостей**), release-бинарник **28.08 МиБ** (29 445 464 байт). Демо examples/character_gpu_demo/demo.test.json — **PASS (4/4 ассерта)**.

GPU — llvmpipe (LLVM 19.1.7, Vulkan).

| Измерение (Release) | Результат |
|---|---|
| Тик персонажей: 2 / 32 персонажа | 86.00 / 201.34 мкс |
| GCP1 (тик 240, со звуком): размер / кодирование / декодирование | 41 960 Б / 90.82 / 140.45 мкс |
| Клонирование `WorldCheckpoint` в памяти (для сравнения) | 124.61 мкс |
| Реплей GRP1, 420 тиков: размер / проверка | 38 918 Б / 34.38 мс |
| Поздний вход UDP loopback, 240 тиков: снимок / фрагменты / время | 42 160 Б / 39 (1 GNK1) / 204.61 мс |
| GPU-кадр 576 экземпляров 320×240 без readback (медиана 10 кадров) | 22.22 мс, 0 байт GPU→CPU |
| Кандидаты по кадрам / потеряно GPU | 444 → 646 → 1131 → 1608 / 0 |
| Последний проверенный кадр: early / late / перекрыто / вне пирамиды | 1389 / 29 / 113 / 77 |
| Стриминг по обратной связи (4 кадра): страниц / пакетов нескольких DAG | 18 / 4 |

Двойной запуск `gera character`: SHA-256 GCP1 `827c97c47b41bd7a4aaeac06ae96ca592ce17cdefb45964e74a04b080bb8b1b4` (одинаков в debug и release), SHA-256 GRP1 `38e27039e1834f6ab44895b37a1545ebc62aad5d2893c97fd43fceba1f29128e`, цепочка хэшей тиков `5f00949f99c45eb62f361fb51c38b74059eec0b78cfcb97b8c716bb9d7e10a2a`. PNG VisBuffer `gera gpu-frame --grid 24` побитно совпал в двух запусках (`4c0beefe…480a`). Поздний вход: сервер и оба клиента — `1b684308018b14d8`.

### Ограничения
- LOD-разрез выбирается на CPU; кандидаты загружаются CPU→GPU только при изменении разреза.
- «Большой мир» — синтетическая сетка 576 экземпляров на llvmpipe, страницы из DAG в памяти.
- Ragdoll без угловых ограничений; контроллер не толкает динамические тела и не поворачивает сущность.
- GCP1 не хранит накопленную WAV-запись; продолжение синтеза бит-в-бит.
- Поздний вход проверен на UDP loopback, без шифрования и аутентификации.

Большинство этих ограничений снято в Этапе 16 (см. ниже).

## GPU-выбор LOD, открытый мир, ragdoll и сетевой персонаж (Этап 16)

### Архитектура
- **GPU-LOD** (`crates/gera-render/src/gpu_driven/lod.rs`, `shaders/gpu_lod.wgsl`): `LodHierarchy` — группы DAG с монотонными ошибками/сферами и BVH (BRANCH 4); `GpuLodStage` кодирует `cs_clear → cs_seed → (cs_prepare → cs_traverse) × уровни` через `dispatch_workgroups_indirect` перед отсечением Этапа 15, кандидаты пишутся прямо в GPU-буфер. `PagePool` — фиксированный пул GPU-слотов страниц, `GpuDrivenScene::set_gpu_lod / sync_gpu_lod_pages`. В режиме проверки — CPU-эталон `GpuLodData::reference` и сравнение `GpuLodCheck` (несовпадения, borderline, нарушения среза).
- **Открытый мир** (`gera-assets::open_world`, `gera-stream::tiles`, `gera-render::virtual_geometry::compress`): GVGZ-сжатие страниц (shuffle + дельта + LZ77 в стиле LZ4), .gpk на диске, file-backed DAG, `WorldTiles` с Floating Origin; `run_open_world` ходит камерой по координатам ~1e7 м, пересобирает набор GPU-LOD при смене тайлов/origin.
- **Персонаж** (`gera-physics::rigid_ragdoll`, `gera-anim::ik`, `gera-physics::push_dynamic_bodies`): `RigidRagdoll` (XPBD твёрдых тел, ball-socket + swing/twist, запись позы), `solve_two_bone_ik` + `humanoid_leg_chains` (IK стоп), толкание динамических тел. Метрики — `CharacterRunReport::phase16`.
- **Сеть** (`gera-net::crypto`, `::secure`, `::net_character`): ChaCha20-Poly1305/HChaCha20 (RFC 8439), `SecureTransport<T>` (PSK-рукопожатие, ключи направлений, анти-повтор), `run_net_character` — задержка ввода по RTT, ввод с seq и подтверждениями, интерполяция удалённых персонажей, ресинк по GLJ1.

### Команды
```bash
gera gpu-lod --grid 24 --timed-frames 10 --gpu-page-slots 256
gera open-world --frames 24 --memory-bytes 524288
gera ragdoll --scenario examples/phase16_demo/character.json
gera net-character --ticks 360 --loss-pct 10 --latency-ticks 3 --jitter-ticks 2
gera test examples/phase16_demo/demo.test.json --json
gera bench --phase16
```
MCP: `gera_gpu_lod`, `gera_open_world`, `gera_ragdoll`, `gera_net_character` (всего **28 инструментов**). Ассерты: `gpu_lod_exact`, `open_world_streamed`, `ragdoll_within_limits`, `net_character_synced`. Схемы: `schemas/gpu-lod.schema.json`, `open-world.schema.json`, `net-character.schema.json` (всего **18**).

### Новые сигнатуры
| Сигнатура | Назначение |
|---|---|
| GVGZ | сжатая страница DAG (shuffle + дельта + LZ77) |
| GSH1 / GSW1 | рукопожатие PSK: nonce клиента + тег / nonce сервера + тег |
| GSE1 | зашифрованный пакет: seq + ChaCha20-Poly1305 |
| GPI1 / GPO1 | пинг/понг для замера RTT |
| GNI1 / GIA1 | ввод клиента с seq и задержкой / подтверждение ввода |
| GCS1 / GRS1 | позиции персонажей для интерполяции / запрос ресинка |

### Замеры (Release, Этап 16)
- **180 тестов зелёные, 0 упавших, 1 ignored** (+17 к Этапу 15), **0 предупреждений clippy**, **28 MCP-инструментов**, **18 схем**, **0 пакетов Bevy**, **166 пакетов** в Cargo.lock (**0 новых зависимостей**), release-бинарник 30 439 288 байт. Демо `examples/phase16_demo/demo.test.json` — **PASS (4/4 ассерта)**.

GPU — llvmpipe (LLVM 19.1.7, Vulkan).

| Измерение (Release) | Результат |
|---|---|
| GPU-LOD, 576 экземпляров: уровней BVH / узлов / слотов | 4 / 89 / 44 352 |
| GPU-LOD против CPU-эталона: несовпадений / borderline / нарушений среза / потеряно | 0 / 0 / 0 / 0 |
| Кадр без readback, медиана 10 кадров: GPU-LOD (2 прогона) / CPU-LOD Этапа 15 | 19.61 и 24.09 мс / 20.63 мс, 0 байт GPU→CPU |
| Сжатие страниц: до → после / коэффициент / декодирование | 186 318 → 101 742 Б / 0.546 / 246.9–252.8 МБ/с |
| Открытый мир, 26 кадров: страниц и байт с диска / пик памяти / бюджет | 15 / 90 873 Б / 204 372 Б / 524 288 Б |
| Сдвиги origin / пересборки GPU-LOD (медиана) / тайлы загр./выгр. | 3 / 7 (6.93 мс) / 43 / 23 |
| Ошибка позиции на 1e7 м: Floating Origin / наивный f32 | 3.7e-6 м / 0.499 м |
| Ragdoll: шарниры / превышение swing / twist / ошибка записанной позы | 0.011 м / 0.034 рад / 0.015 рад / 0.017 м |
| IK стоп: решений / макс. ошибка | 1 256 / 9.0e-7 м |
| Тик персонажей (IK + ragdoll твёрдых тел): 2 / 32 | 77.6 / 276.1 мкс |
| Сеть 360 тиков, 3±2 тика, 10 % потерь: задержка ввода / интерполяция | 6 / 7 тиков (RTT 6–10) |
| Потеряно пакетов / неожиданных рассинхронизаций / ресинк | 390–393 / 0 / 22–28 тиков (снимок ~42 КБ) |
| Ошибка удалённого персонажа: интерполяция / предсказание «как есть» | 0.0083 и 0.035 м / 0.17 и 0.27 м |
| ChaCha20-Poly1305, пакеты 1 КБ: шифрование / расшифрование | 278 / 285 МБ/с |

Двойные запуски: `gera open-world` — run_hash `31cca3bdf9d4ad5d` оба раза; `gera net-character` — run_hash `bf4540da98880bf4`, хэш сервера и обоих клиентов `d07a765eea41a577`; `gera ragdoll` — SHA-256 GCP1 `498d2979f4ddaeb0c3fa257638c6023fe31ec8124ee6d4a34750cb396cecc2fc`; `gera gpu-lod --grid 12` — хэши проходов `3dbc62b221c9b1ff` = `3dbc62b221c9b1ff`.

### Ограничения
- Обход GPU-LOD поуровневый (проходов = глубина BVH), без отсечения поддеревьев по Hi-Z.
- Открытый мир — процедурные тайлы из 2 DAG, синхронное чтение страниц, вытеснение при бюджете 512 КБ не понадобилось.
- Ragdoll не взаимодействует с динамическими телами; ящики демо без гравитации (в ядре нет столкновений dynamic ↔ static для AABB).
- Сеть: только PSK, без обмена ключами; криптография без внешнего аудита; ресинк — полный снимок; проверено на симулированной сети, не на реальном UDP с потерями.

План Этапа 17 — в `spec/02-roadmap.md`.

## Документация и исследования

- `research/06-from-scratch-aaa-architecture.md` — выбор языка (Rust vs C23/Zig), архитектура `gera-ecs`, GPU-driven рендер, XPBD-физика и стриминг.
- `research/07-phase5-native-ecs-and-jobs.md` — собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`).
- `research/08-phase6-gpu-driven-render.md` — GPU-driven AAA архитектура `gera-render` поверх `wgpu 30` и паритет hardware Vulkan ↔ Lavapipe.
- `research/09-phase7-deterministic-xpbd-physics-and-streaming.md` — детерминированная SoA XPBD-физика, параллельный DAG-планировщик волн и чанковый стриминг мира.
- `research/10-phase8-sculta-and-audio.md` — CLI-мост Sculta, SHA-256 кэш, GLB-декодер и детерминированное процедурное аудио.
- `research/11-phase9-deterministic-netcode-and-mcp.md` — детерминированный мультиплеер (`gera-net`) и AI-native MCP-сервер (`gera-mcp`).
- `research/12-phase10-zero-copy-assets-gpk.md` — zero-copy конвейер ассетов `.gpk` v1 (`gera-assets`), сравнение с `rkyv`/`mmap`, FlatBuffers и Cap'n Proto.
- `research/13-phase11-anim-and-ui.md` — исследование SoA-скелетной анимации (ozz, ACL, LBS vs DQS, GPU compute) и AI-native UI (Taffy, Clay, egui, Xilem/Masonry, AccessKit).
- `research/18-phase16-gpu-lod-open-world-net-character.md` — GPU-выбор LOD-среза (поуровневый обход BVH групп), сжатие страниц и Floating Origin, XPBD ragdoll со swing/twist и IK, ChaCha20-Poly1305, задержка ввода, интерполяция и ресинк.
- `research/17-phase15-gpu-driven-character-late-join.md` — GPU Hi-Z и косвенный растр, стриминг по обратной связи, контроллер персонажа, анимационный граф, ragdoll, GCP1/GRP1, поздний вход.
- `spec/01-architecture.md` — актуальная слоистая архитектура v0.2 (Zero-Bevy).
- `research/14-phase12-nav-visbuffer-ddgi.md` — исследование навигации (Recast/heightfield, A* + funnel, ORCA/RVO2), Visibility Buffer (`R32Uint` PVP vs 64-bit atomics) и DDGI (Majercik 2019).
- `spec/02-roadmap.md` — актуальная дорожная карта этапов 1–17 с критериями готовности (DoD).
- `research/15-phase13-hotreload-script-virtual-geometry.md` — исследование DAG кластерных LOD, детерминированных скриптовых ВМ и транзакционного hot-reload.
- `research/16-phase14-unified-runtime-live-inspect-gpu-culling.md` — исследование единого детерминированного рантайма, live-инспекции, запекания DAG и GPU-отсечения кластеров.
