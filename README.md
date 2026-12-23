# Gera — Сверхлёгкий AAA AI-Native игровой движок с нуля на Rust

**Gera** — это собственный модульный игровой движок на **Pure Rust (Edition 2024, MSRV `1.97.1`)** без зависимости от Bevy или сторонних монолитных движков. Движок строится вокруг двух главных целей:

1. **Максимальная понятность и удобство для ИИ-агентов** — декларативные JSON/RON-сцены и механики, семантические селекторы (`@player`, `tag:enemy`, `near(@player, 5.0)`), delta-first JSON-инспекция ECS, Spatial Contact Graph, встроенный headless-рендер (`quad` PNG) и детерминированный тестовый раннер (`.test.json` + Golden PNG SSIM/PSNR).
2. **Максимальная производительность и лёгкость под ААА-проекты** — Data-Oriented Design (собственные zero-dependency ядра `gera-ecs` и `gera-jobs`), SIMD-математика с f64-миром (`gera-math`), zero-alloc горячий тик и поэтапный GPU-driven рендер (bindless, meshlets, Hi-Z culling, Radiance Cascades GI).

---

## Текущий статус

- **Версия workspace:** `0.2.0` (Zero-Bevy Native Kernel)
- **Завершённые этапы:**
 - **Этап 1** *(21.12.2026)* — Исследование, аудит среды, первичная спецификация.
 - **Этап 2** *(21.12.2026)* — Cargo workspace, `gera-schema` (Draft 2020-12 JSON Schema, валидатор, парсер селекторов), `gera-cli`, эталонные примеры.
 - **Этап 3** *(22.12.2026)* — `gera-core` (детерминированный рантайм, `FixedClock`, `WorldRng`, `SemanticRegistry`, механики, чекпоинты), `gera-scene` (AABB-размещение, префабы, патчи), `gera run`.
 - **Этап 4** *(22.12.2026)* — `gera-inspect` (delta-first инспекция, Spatial Contact Graph, JSON-RPC 2.0), `gera-headless` (`wgpu 30` + Lavapipe offscreen PNG + 4-view quad), `gera-test` (`.test.json`, `--randomize-schedule`, Golden PNG diff MAE/RMSE/PSNR/SSIM).
 - **Этап 5** *(23.12.2026)* — **Собственное Zero-Bevy ядро (`gera-math`, `gera-jobs`, `gera-ecs`) + `gera bench`**: полностью удалены все 15 крейтов `bevy_*` (`0` в `Cargo.lock`), реализованы `gera-math` (`WorldPos` f64, `Transform`, `Aabb`, `Ray`, `Frustum`), `gera-jobs` (lock-free chunk work-stealing + детерминированный режим), расширенный `gera-ecs` (SoA `SparseSet` с O(1) SIMD fast-path, `TagSet`, `Resources`, `CommandBuffer`, стадийный DAG `Schedule`) и JSON-профилировщик `gera bench`.
- **Следующий этап:** **Этап 6** — GPU-Driven AAA рендер (`gera-render`: PBR, тени, GPU frustum/Hi-Z culling, meshlets, сохранение 100% headless-паритета).

---

## Бенчмарки: До (Bevy 0.20.1) vs После (Gera v2 Native Kernel, 0 Bevy)

Все замеры выполнены на Linux x86_64 (Rust Edition 2024, `clang + mold`, `--release`, `unsafe_code = "forbid"`):

| Метрика | До (Bevy 0.20.1) | После (Gera v2, 0 Bevy) | Изменение |
|---|---:|---:|---:|
| Крейтов `bevy_*` в `Cargo.lock` | `15` | **`0`** | **−100%** |
| Всего пакетов в `Cargo.lock` | `221` | **`153`** | **−68 (−30.8%)** |
| Чистая release-сборка `gera-cli` | `47.23 с` | **`33.97 с`** | **−28.1%** |
| Размер release-бинарника `gera` | `16.74 МБ` | **`12.19 МБ`** | **−27.1%** |
| Размер stripped-бинарника `gera` | `11.37 МБ` | **`8.80 МБ`** | **−22.6%** |
| Spawn `100 000` сущностей (`Pos` + `Vel`) | `8 350 мкс` | **`6 463 мкс`** (15.47M/с) | **1.29× быстрее** |
| Iter_mut `100 000` сущностей (100 тиков) | `241.60 мкс/тик` | **`159.23 мкс/тик`** (**628.0M/с**) | **1.52× быстрее** |
| Despawn `100 000` сущностей | `6 085 мкс` | **`1 494 мкс`** (66.93M/с) | **4.07× быстрее** |
| RSS RAM после `100 000` сущностей | `13 848 КБ` | **`10 656 КБ`** | **−23.0% RAM** |
| Peak RSS (`VmHWM`) | `28 736 КБ` | **`20 236 КБ`** | **−29.6% RAM** |
| `GeraApp` тик `10 000` сущностей | `2 810.95 мкс/тик` | **`1 382.65 мкс/тик`** | **2.03× быстрее** |
| Тесты / Clippy (`-D warnings`) | 31 passed | **43 passed / 0 warnings** | `unsafe_code = "forbid"` |

> При бюджете 60 Гц (`16.67 мс` на кадр) симуляция **100 000 динамических сущностей** в `gera-ecs` занимает всего **0.16 мс (< 1% бюджета кадра)**. Проверить на своей машине: `gera bench`.

---|---:|---:|---:|
| Крейтов `bevy*` в `Cargo.lock` | `15` | **`0`** | **-100%** |
| Всего крейтов в `Cargo.lock` | `221` | **`151`** | **-70 (-31.7%)** |
| Внешних зависимостей у `gera-ecs` | — | **`0` (pure `std`)** | минимально возможно |
| Размер debug-бинарника `gera` | `59 МБ` | **`43 МБ`** | **-16 МБ (-27.1%)** |
| Release-сборка ядра `gera-ecs` | — | **`0.64 с`** | мгновенная итерация |
| Спавн `100 000` сущностей (`Pos` + `Vel`, release) | — | **`8.21 мс`** | ~12.2M сущностей/с |
| `100 000` сущностей × `100` тиков (`10M` обновлений, 1 поток, release) | — | **`31.24 мс` (`0.31 мс/тик`)** | **`320.09M` обновлений/с** |
| Тесты workspace (`cargo test --workspace`) | 31 passed | **`36 passed, 0 failed`** | +5 тестов `gera-ecs` |
| `cargo clippy --workspace --all-targets -- -D warnings` | чист | **0 предупреждений** | `unsafe_code = "forbid"` |

> При бюджете 60 Гц (`16.67 мс` на кадр) симуляция **100 000 динамических сущностей** в одном потоке на безопасном Rust занимает всего **0.31 мс (1.9% бюджета кадра)**.

---

## Архитектура и структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                         # Cargo workspace (v0.2.0, Rust Edition 2024, 0 Bevy deps, unsafe_code=forbid)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-math/                     # Слой 1: SIMD-математика поверх glam, f64 WorldPos, Transform, Aabb, Ray, Frustum
│   ├── gera-jobs/                     # Слой 1: zero-dependency lock-free chunk work-stealing JobPool + DeterministicSingleThread
│   ├── gera-ecs/                      # Слой 1: zero-dependency SoA ECS (EntityId, SparseSet<T>, TagSet, Resources, CommandBuffer, staged DAG Schedule)
│   ├── gera-schema/                   # Слой 2: декларативные схемы, парсер селекторов, JSON Schema Draft 2020-12, валидатор
│   ├── gera-core/                     # Слой 2: детерминированный рантайм GeraApp поверх gera-ecs, FixedClock, WorldRng, механики, чекпоинты
│   ├── gera-scene/                    # Слой 3: AABB-размещение (on_top_of/next_to/inside), префабы, патчи, загрузчик SceneSpec
│   ├── gera-inspect/                  # Слой 3: delta-first GeraInspector, Spatial Contact Graph, JSON-RPC 2.0 сервер
│   ├── gera-headless/                 # Слой 3: автономный wgpu 30 + gera-math + Lavapipe offscreen-рендерер (single + 4-view quad + manifest)
│   ├── gera-test/                     # Слой 4: раннер .test.json, --randomize-schedule, pure-Rust Golden PNG diff (MAE/RMSE/PSNR/SSIM)
│   └── gera-cli/                      # Слой 4: единый CLI `gera`
├── schemas/                           # Экспортированные Draft 2020-12 JSON Schema (project, scene, test)
├── examples/                          # Эталонные сцены и .test.json тесты
├── research/                          # Исследования (включая 06-from-scratch-aaa-architecture.md)
└── spec/                              # Архитектурная спецификация (01-architecture.md) и Roadmap (02-roadmap.md)
```

### Ключевые возможности ядра `gera-ecs`
- **Generational `Entity` (64-bit: `index: u32` + `generation: u32`)** + free-list аллокатор: O(1) выделение/удаление с полной защитой от ABA-ошибок.
- **Contiguous SoA `SparseSet<T>`**: O(1) вставка и swap-remove, плотные массивы `dense_data: Vec<T>` для кэша L1/L2 и LLVM SIMD авто-векторизации.
- **Безопасный split-borrow (`World::storages_mut_2` / `for_each_mut_2`)**: одновременное мутабельное заимствование нескольких SoA-колонок через `slice::split_at_mut` без `unsafe` и без аллокаций.
- **Детерминированный DAG `Schedule`**: топологическая сортировка (алгоритм Кана), обнаружение циклов (`EcsError::ScheduleCycle`), встроенный `shuffle_seed: Option<u64>` (SplitMix64) для автоматического поиска скрытых гонок порядка систем.

---

## Быстрый старт и команды

```bash
# 1. Прогнать все тесты (36 тестов across 8 crates)
cargo test --workspace

# 2. Строгий Clippy (unsafe_code = forbid, unwrap_used = deny)
cargo clippy --workspace --all-targets -- -D warnings

# 3. Запустить бенчмарк SoA ECS на 100 000 сущностей (release)
cargo run --release -p gera-ecs --example bench_100k

# 4. Команды CLI `gera`
cargo run -p gera-cli -- spec --topic scene
cargo run -p gera-cli -- validate examples/minimal_scene.json
cargo run -p gera-cli -- run examples/minimal_scene.json --ticks 60 --json
cargo run -p gera-cli -- inspect examples/minimal_scene.json --lint-spatial
cargo run -p gera-cli -- render examples/minimal_scene.json --view quad --out /tmp/quad.png
cargo run -p gera-cli -- test examples/minimal_scene.test.json --randomize-schedule
```

---

## Документация и исследования

- `research/06-from-scratch-aaa-architecture.md` — выбор языка (Rust vs C23/Zig), архитектура `gera-ecs`, GPU-driven рендер (bindless, meshlets, Hi-Z, Radiance Cascades GI), XPBD-физика и стриминг.
- `spec/01-architecture.md` — актуальная слоистая архитектура v0.2 (Zero-Bevy).
- `spec/02-roadmap.md` — актуальная дорожная карта этапов 1–9 с критериями готовности (DoD).

---

## Лицензия

Двойная лицензия **MIT OR Apache-2.0** (аналогично Bevy). Интеграция со Sculta (GPL-3.0) на Этапе 5 выполняется строго через внешний процесс CLI/MCP без линковки в код движка.
