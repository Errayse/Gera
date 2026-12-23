# Gera — Сверхлёгкий AAA AI-Native игровой движок с нуля на Rust

**Gera** — это собственный модульный игровой движок на **Pure Rust (Edition 2024, MSRV `1.97.1`)** без зависимости от Bevy или сторонних монолитных движков. Движок строится вокруг двух главных целей:

1. **Максимальная понятность и удобство для ИИ-агентов** — декларативные JSON/RON-сцены и механики, семантические селекторы (`@player`, `tag:enemy`, `near(@player, 5.0)`), delta-first JSON-инспекция ECS, Spatial Contact Graph, декларативный `RenderGraph` с JSON-телеметрией `RenderStats`, встроенный headless-рендер (`quad` PNG) и детерминированный тестовый раннер (`.test.json` + Golden PNG SSIM/PSNR).
2. **Максимальная производительность и лёгкость под ААА-проекты** — Data-Oriented Design (собственные zero-dependency ядра `gera-ecs` и `gera-jobs`), SIMD-математика с f64-миром (`gera-math`), zero-alloc горячий тик и **GPU-driven AAA-рендер `gera-render`** (compute frustum + Hi-Z culling, `draw_indexed_indirect`, meshlets 64v/126t, Cook-Torrance PBR, 3-каскадные CSM-тени).

---

## Текущий статус

- **Версия workspace:** `0.2.0` (Zero-Bevy Native Kernel + GPU-Driven AAA Renderer)
- **Завершённые этапы:**
 - **Этап 1** *(21.12.2026)* — Исследование, аудит среды, первичная спецификация.
 - **Этап 2** *(21.12.2026)* — Cargo workspace, `gera-schema` (Draft 2020-12 JSON Schema, валидатор, парсер селекторов), `gera-cli`, эталонные примеры.
 - **Этап 3** *(22.12.2026)* — `gera-core` (детерминированный рантайм, `FixedClock`, `WorldRng`, `SemanticRegistry`, механики, чекпоинты), `gera-scene` (AABB-размещение, префабы, патчи), `gera run`.
 - **Этап 4** *(22.12.2026)* — `gera-inspect` (delta-first инспекция, Spatial Contact Graph, JSON-RPC 2.0), `gera-headless` (`wgpu 30` + Lavapipe offscreen PNG + 4-view quad), `gera-test` (`.test.json`, `--randomize-schedule`, Golden PNG diff MAE/RMSE/PSNR/SSIM).
 - **Этап 5** *(23.12.2026)* — **Собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`) + `gera bench`**: полностью удалены все крейты `bevy_*` (`0` в `Cargo.lock`), реализованы `gera-math`, `gera-jobs`, `gera-ecs` и JSON-профилировщик `gera bench`.
 - **Этап 6** *(23.12.2026)* — **GPU-Driven AAA рендер (`gera-render`)**: декларативный `RenderGraph`, meshlets 64v/126t, GPU compute frustum + Hi-Z culling, `draw_indexed_indirect`, Cook-Torrance PBR, 3-каскадные CSM-тени с 3×3 PCF и ACES Filmic, интеграция в `gera-headless` и `gera bench`, 100% побитово детерминированный headless-паритет на Lavapipe.
- **Следующий этап:** **Этап 7** — Детерминированная SoA-физика (`gera-physics`: XPBD, BVH/Spatial-Hash broadphase) и чанковый стриминг мира (`gera-stream`).

---

## Бенчмарки: Gera v2 Native Kernel + GPU-Driven Render (0 Bevy)

Все замеры выполнены на Linux x86_64 (Rust Edition 2024, `clang + mold`, `--release`, `unsafe_code = "forbid"`):

### 1. Ядро ECS / Jobs / Runtime (`gera bench --entities 100000 --ticks 10`)

| Метрика | До (Bevy 0.20.1) | После (Gera v2, 0 Bevy) | Изменение |
|---|---:|---:|---:|
| Крейтов `bevy_*` в `Cargo.lock` | `15` | **`0`** | **−100%** |
| Всего пакетов в `Cargo.lock` | `221` | **`154`** | **−67 (−30.3%)** |
| Размер release-бинарника `gera` | `16.74 МБ` | **`11.87 МБ`** (12 442 352 Б) | **−29.1%** |
| Spawn `100 000` сущностей (`Pos` + `Vel`) | `8 350 мкс` | **`6 253 мкс`** (15.99M/с) | **1.34× быстрее** |
| Iter_mut `100 000` сущностей | `241.60 мкс/тик` | **`165.60 мкс/тик`** (**603.9M/с**) | **1.46× быстрее** |
| Parallel jobs (`gera-jobs`, 100k chunks) | — | **`159.25 мкс/проход`** | 0 внешних зависимостей |
| Despawn `100 000` сущностей | `6 085 мкс` | **`1 420 мкс`** (70.42M/с) | **4.29× быстрее** |
| RSS RAM после `100 000` сущностей | `13 848 КБ` | **`10 556 КБ`** | **−23.8% RAM** |
| `GeraApp` тик `10 000` сущностей | `2 810.95 мкс/тик` | **`1 386.70 мкс/тик`** | **2.03× быстрее** |
| Тесты / Clippy (`-D warnings`) | 31 passed | **49 passed / 0 warnings** | `unsafe_code = "forbid"` |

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

---

## Архитектура и структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                         # Cargo workspace (v0.2.0, 11 crates, Rust Edition 2024, 0 Bevy deps, unsafe_code=forbid)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-math/                     # Слой 1: SIMD-математика поверх glam, f64 WorldPos, Transform, Aabb, Ray, Frustum
│   ├── gera-jobs/                     # Слой 1: zero-dependency lock-free chunk work-stealing JobPool + DeterministicSingleThread
│   ├── gera-ecs/                      # Слой 1: zero-dependency SoA ECS (EntityId, SparseSet<T>, TagSet, Resources, CommandBuffer, staged DAG Schedule)
│   ├── gera-schema/                   # Слой 2: декларативные схемы, парсер селекторов, JSON Schema Draft 2020-12, валидатор
│   ├── gera-core/                     # Слой 2: детерминированный рантайм GeraApp поверх gera-ecs, FixedClock, WorldRng, механики, чекпоинты
│   ├── gera-scene/                    # Слой 3: AABB-размещение (on_top_of/next_to/inside), префабы, патчи, загрузчик SceneSpec
│   ├── gera-inspect/                  # Слой 3: delta-first GeraInspector, Spatial Contact Graph, JSON-RPC 2.0 сервер
│   ├── gera-render/                   # Слой 3: GPU-driven AAA рендер (wgpu 30): RenderGraph, meshlets 64v/126t, CSM, compute frustum/Hi-Z culling, indirect PBR
│   ├── gera-headless/                 # Слой 3: автономный offscreen-рендерер поверх gera-render (single + 4-view quad PNG + JSON manifest с RenderStats)
│   ├── gera-test/                     # Слой 4: раннер .test.json, --randomize-schedule, pure-Rust Golden PNG diff (MAE/RMSE/PSNR/SSIM)
│   └── gera-cli/                      # Слой 4: единый CLI `gera` (включая `gera bench` и `gera render`)
├── schemas/                           # Экспортированные Draft 2020-12 JSON Schema (project, scene, test)
├── examples/                          # Эталонные сцены и .test.json тесты
├── research/                          # Исследования (включая 06–08)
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
# 1. Прогнать все тесты (49 тестов across 11 crates)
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
```

---

## Документация и исследования

- `research/06-from-scratch-aaa-architecture.md` — выбор языка (Rust vs C23/Zig), архитектура `gera-ecs`, GPU-driven рендер, XPBD-физика и стриминг.
- `research/07-phase5-native-ecs-and-jobs.md` — собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`).
- `research/08-phase6-gpu-driven-render.md` — GPU-driven AAA архитектура `gera-render` поверх `wgpu 30` и паритет hardware Vulkan ↔ Lavapipe.
- `spec/01-architecture.md` — актуальная слоистая архитектура v0.2 (Zero-Bevy).
- `spec/02-roadmap.md` — актуальная дорожная карта этапов 1–9 с критериями готовности (DoD).

---

## Лицензия

Двойная лицензия **MIT OR Apache-2.0** (аналогично Bevy). Интеграция со Sculta (GPL-3.0) на Этапе 5 выполняется строго через внешний процесс CLI/MCP без линковки в код движка.
