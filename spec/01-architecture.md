# Спецификация 01: Архитектура игрового движка Gera v2 (From-Scratch AAA, Zero Bevy)

Версия: **2.0** (23 декабря 2026)  
Предыдущая версия: v1.0 (фасад поверх Bevy 0.20.1 — упразднена решением о переходе на собственное ядро с нуля).

---

## 1. Миссия и архитектурные принципы

**Gera** — сверхлёгкий, высокопроизводительный **AI-Native игровой движок с нуля на Rust**, спроектированный одновременно для двух задач:
1. **Полная автономность ИИ-агентов:** агент может собрать, проверить, визуально осмотреть, профилировать и протестировать игру целиком через декларативные спецификации, JSON-инспекцию, headless-рендер и детерминированные автотесты.
2. **Производительность и функциональность уровня ААА:** нулевой балласт сторонних фреймворков (0 зависимостей от Bevy), Data-Oriented SoA ECS, GPU-Driven Bindless Vulkan 1.4 рендер (Visibility Buffer + Meshlets), zero-copy ассет-стриминг и открытые миры с `f64` floating-origin.

### Шесть жёстких правил архитектуры
1. **Zero Bevy, минимум зависимостей:** никаких тяжёлых зонтичных фреймворков и proc-macro рефлексии. Каждый крейт имеет узкую ответственность и быструю инкрементальную компиляцию.
2. **Контролируемый `unsafe`:** на уровне воркспейса действует `unsafe_code = "forbid"`. Локальный `unsafe` (с обязательными `// SAFETY:` и Miri-тестами) допускается **только** в `gera-ecs`, `gera-rhi` и C-ABI мостах (`gera-physics`, hot-reload плагины).
3. **Data-First & Zero-Compile Iteration:** сцены, размещение (`place.on`), префабы, материалы, анимационные графы, механики, сетевые правила, UI и тесты описываются в JSON/RON и валидируются за < 5 мс без перекомпиляции Rust.
4. **Побитовый детерминизм:** единый `FixedClock`, сидированный `ChaCha8Rng` (`WorldRng`), детерминированный DAG-планировщик систем и встроенный режим рандомизации расписания (`--randomize-schedule`) для автоматического отлова гонок порядка.
5. **Dual-Mode Rendering (AAA GPU + Headless CPU):** один и тот же `WorldSnapshot` / граф сцены рендерится как на максимальном Vulkan 1.4 Bindless GPU-пайплайне, так и в автономном CPU Lavapipe headless-режиме для 4-ракурсной AI-верификации.
6. **Измеримый бюджет производительности:** все ключевые метрики (время кадра, тик ECS, draw calls, мешлеты, RAM/VRAM, размер бинарника) доступны ИИ-агенту в JSON через `gera bench`.

---

## 2. Целевые бюджеты производительности и ресурсов

| Метрика | Целевой бюджет Gera v2 | Как проверяется |
|---|---|---|
| Валидация сцены (`gera validate`) | **< 5 мс** (сейчас 1.3–1.7 мс) | `gera bench --validate` |
| Размер release-бинарника `gera` (headless core) | **< 8 МБ** (полный с рендером < 25 МБ) | CI + `gera bench` |
| Инкрементальная пересборка 1 крейта (`mold`) | **< 1.5 с** | CI build timing |
| Базовый RAM (пустой мир + runtime) | **< 16 МБ** | `gera bench --memory` |
| Пропускная способность `gera-ecs` (100k сущностей, Transform+Velocity) | **< 0.5 мс / тик** (0 аллокаций в hot-loop) | `criterion` / `gera bench` |
| 4-ракурсный headless `quad` рендер на CPU (Lavapipe) | **< 250 мс** (800×600 RGBA) | `gera-headless` tests |
| Целевой AAA-рендер (1440p, Visibility Buffer + VSM + DDGI) | **< 8.3 мс (120 FPS)** / **< 16.6 мс (60 FPS)** на среднем GPU | GPU timestamp queries в `gera bench` |
| Загрузка скомпилированного ассет-пакета (`.gpk`, `rkyv`+`mmap`) | **< 1 мс** (zero-copy) | `gera-assets` bench |

---

## 3. Пятислойная архитектура

```text
┌───────────────────────────────────────────────────────────────────────────┐
│ СЛОЙ 5: AI-NATIVE ИНСТРУМЕНТАРИЙ И CLI                                    │
│   gera-cli (validate/run/render/inspect/test/bench/pack/net)  |  gera-mcp │
├───────────────────────────────────────────────────────────────────────────┤
│ СЛОЙ 4: ДЕКЛАРАТИВНЫЙ КОНТУР, ИНСПЕКЦИЯ И ТЕСТИРОВАНИЕ (готово в v1!)     │
│   gera-schema (0 engine deps) | gera-scene | gera-inspect | gera-test     │
├───────────────────────────────────────────────────────────────────────────┤
│ СЛОЙ 3: AAA-ПОДСИСТЕМЫ ГЕЙМПЛЕЯ, МИРА И СЕТИ                              │
│   gera-physics | gera-anim | gera-audio | gera-world | gera-mechanics     │
│   gera-net (UDP/QUIC) | gera-ui (GPU Flexbox/MSDF) | gera-sculta          │
├───────────────────────────────────────────────────────────────────────────┤
│ СЛОЙ 2: ГРАФИКА И АССЕТЫ (GPU-DRIVEN + ZERO-COPY)                         │
│   gera-render (VisBuffer, Meshlets, PBR, VSM, DDGI) | gera-headless (CPU) │
│   gera-rhi (Vulkan 1.4 Bindless ash + Portable wgpu) | gera-assets (.gpk) │
├───────────────────────────────────────────────────────────────────────────┤
│ СЛОЙ 1: СВЕРХЛЁГКОЕ ЯДРО (ZERO BEVY)                                      │
│   gera-core (GeraApp, FixedClock, WorldRng, SemanticRegistry, Snapshots)  │
│   gera-ecs (SoA Archetype + SparseSet + DAG Scheduler)                    │
│   gera-jobs (Lock-free Work-Stealing) | gera-math (glam SIMD + f64)       │
└───────────────────────────────────────────────────────────────────────────┘
```

---

## 4. Граф крейтов (`crates/gera-*`)

### Слой 1 — Сверхлёгкое ядро (0 зависимостей от Bevy)
- **`gera-math`** — SIMD-математика поверх `glam` (`Vec3`, `Mat4`, `Quat`), `f64` мировые координаты (`WorldPos(DVec3)`), `Transform`, `Aabb`, `Frustum`, `Ray`.
- **`gera-jobs`** — лёгкий lock-free work-stealing пул потоков (Chase-Lev deque), `parallel_for_chunks`, барьеры `JobCounter`, детерминированный 1-поточный режим.
- **`gera-ecs`** — Data-Oriented гибридный Archetype SoA (выравнивание 64B) + Sparse-Set ECS, поколенческие `EntityId(u64)`, пакетные `CommandBuffer`, детерминированный DAG-планировщик систем с режимом `ScheduleMode::Randomized(seed)`, frame-арены без аллокаций в hot-loop.
- **`gera-core`** — стабильный фасад приложения: `GeraApp`, `GeraConfig`, `FixedClock`, `WorldRng` (`ChaCha8Rng` + `fork`), `SemanticRegistry` (селекторы `@name`, `tag:`, `has:`, `near(...)`, `and/or/not`), очередь `InputEvent`, транзакционные чекпоинты (`save_checkpoint`/`restore_checkpoint`), `WorldSnapshot`.

### Слой 2 — Графика и ассеты
- **`gera-rhi`** — тонкий Hardware Abstraction Layer + `RenderGraph`. Два бэкенда:
  - `vulkan` (основной ААА): `ash` + `gpu-allocator`, Vulkan 1.4 Dynamic Rendering, Descriptor Buffers, Bindless, Multi-Draw Indirect Count, Mesh Shaders, Async Compute.
  - `wgpu` (переносимый / headless CPU Lavapipe).
- **`gera-render`** — GPU-Driven ААА-рендерер: Two-Pass Hi-Z/Frustum/Cone Culling, Meshlets + DAG Cluster LOD, 64-bit Visibility Buffer + tile-classified PBR материалы (Metallic-Roughness, Clearcoat, Subsurface, IBL), VSM/CSM тени, DDGI/SDFGI + экспериментальный ReSTIR GI, froxel volumetrics, GPU compute-частицы, HDR AgX/ACES, хук апскейлинга (TAA/FSR/XeSS). Visibility Buffer, DDGI и виртуальная геометрия: DAG кластерных LOD, стриминг страниц и бюджет треугольников (Этап 13).
- **`gera-headless`** *(уже реализован, сохраняется)* — автономный CPU offscreen-рендерер (`single` и 4-ракурсный `quad` PNG + 2D bbox JSON-манифест) на Lavapipe без X11/GPU.
- **`gera-assets`** — VFS, компиляция ассетов в zero-copy бинарные пакеты `.gpk` (`rkyv` + `mmap`), KTX2/BC7/ASTC текстуры, `meshopt`-мешлеты, асинхронный стриминг мипов и кластеров (`io_uring`/IO-пул). Реализованный hot-reload: поколения ассетов и транзакционная очередь на границе тика (Этап 13).

### Слой 3 — ААА-подсистемы
- **`gera-sculta`** — нативная интеграция со Sculta через внешний CLI/MCP-процесс (без GPL-линковки!) + SHA-256 кэш `.glb` → компиляция в `.gpk`.
- **`gera-physics`** — детерминированный фасад 3D-физики: Rapier3D (`enhanced-determinism`, pure Rust) по умолчанию + опциональный `backend-jolt` (JoltPhysics C-ABI) для экстремальных ААА-нагрузок.
- **`gera-anim`** — GPU-скиннинг, декларативные State Machines и Blend Trees (JSON/RON), Two-Bone & FABRIK IK, Root Motion.
- **`gera-audio`** — lock-free DSP-миксер (`cpal`), 3D-звук (HRTF, затухание, окклюзия через физику), процедурный SFX из JSON.
- **`gera-world`** — `f64` floating-origin, асинхронный стриминг чанков/ячеек, HLOD, генерация и поиск путей по NavMesh + RVO-избегание.
- **`gera-mechanics`** — декларативный движок игровых правил (JSON/RON) + опциональный `ScriptRuntime` (Luau / WASM / C-ABI `cdylib` hot-reload).
- **`gera-script`** *(готово, Этап 13)* — декларативные JSON-скрипты, регистровая детерминированная ВМ Q32.32 с топливом и `capabilities`; `HotRuntime` применяет транзакции hot-reload сцен, UI, скриптов и .gpk-оверлеев перед фиксированным тиком.
- **`gera-net`** — собственный клиент-серверный транспорт (UDP/QUIC), битовые delta-снапшоты, interest management по чанкам, Client-Side Prediction, Server Reconciliation, Snapshot Interpolation, Lag Compensation.
- **`gera-ui`** — декларативный GPU HUD/UI (Flexbox + MSDF-текст + инспекция UI-элементов через `gera-inspect`).

### Слой 4–5 — AI-Native контур (уже работает и сохраняется!)
- **`gera-schema`** *(готово)* — чистые схемы JSON/RON, парсер семантических селекторов, статический валидатор, JSON Schema Draft 2020-12.
- **`gera-scene`** *(готово)* — спаун сцен, реляционное AABB-размещение `place.on` (топосортировка Кана + детекция циклов), префабы, атомарные патчи.
- **`gera-inspect`** *(готово)* — `GeraInspector`, delta-first `gera.observe`, пространственный граф контактов `lint_spatial`, JSON-RPC 2.0 + HTTP/1.1 сервер.
- **`gera-test`** *(готово)* — декларативные `.test.json`, рандомизация расписания, pure-Rust Golden PNG diff (`MAE`/`RMSE`/`PSNR`/`SSIM`).
- **`gera-cli`** *(готово, расширяется)* — `gera spec | validate | schema-export | run | inspect | render | test | bench | pack`.
- **`gera-mcp`** *(готово)* — нативный MCP-сервер поверх инспектора, рендера, тестов и бенчмарков; **15 инструментов**, включая скрипты, hot-reload и виртуальную геометрию.

---

## 5. Хирургическая миграция с v1 на v2 (Этап 5)

Благодаря строгой изоляции на Этапах 1–4 миграция проходит **без переписывания верхних слоёв**:

| Крейт | Зависимость от Bevy сейчас | Действие на Этапе 5 |
|---|---|---|
| `gera-schema` | **Нет (0)** | Сохраняется без изменений |
| `gera-scene` | **Нет (0)** | Сохраняется без изменений |
| `gera-inspect` | **Нет (0)** | Сохраняется без изменений |
| `gera-test` | **Нет (0)** | Сохраняется без изменений |
| `gera-cli` | **Нет (0)** | Добавляется команда `gera bench` |
| `gera-headless` | Только `bevy_math` | 1-строчная замена `bevy_math` → `gera-math` |
| `gera-core` | `bevy_*` только в `bevy_adapter.rs` | Удаление `bevy_adapter.rs`, переключение на `gera-ecs` + `gera-jobs` + `gera-math` |
| `Cargo.toml` | 5 workspace deps (15 пакетов в lock) | Полное удаление всех `bevy_*` из `Cargo.toml` и `Cargo.lock` |

**Критерий успеха миграции:** все существующие 31+ тестов воркспейса + новые тесты и бенчмарки `gera-ecs`/`gera-jobs` зелёные, `grep -c bevy_ Cargo.lock == 0`, зафиксирован измеримый выигрыш по времени сборки, размеру бинарника, RAM и скорости тика.
