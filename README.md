# Gera — собственный сверхлёгкий AI-Native ААА игровой движок на Rust (с нуля)

**Gera** — высокопроизводительный игровой движок на **Rust**, создаваемый **с нуля** (полный отказ от Bevy в архитектуре **v2**) для двух целей одновременно:
1. **Максимальная понятность и автономность для ИИ-агентов:** декларативные сцены/механики, семантические селекторы, реляционное AABB-размещение, delta-first JSON-инспекция, CPU headless-рендер и детерминированные автотесты.
2. **Лёгкость и производительность уровня ААА:** собственный Data-Oriented SoA ECS (`gera-ecs`), lock-free work-stealing (`gera-jobs`), GPU-Driven Bindless Vulkan 1.4 рендер (Visibility Buffer + Meshlets + Hi-Z), zero-copy ассет-стриминг (`rkyv`+`mmap`), открытые миры (`f64` floating-origin), детерминированная 3D-физика, GPU-скиннинг, 3D-аудио и собственный UDP/QUIC неткод.

> Репозиторий: [Errayse/Gera](https://github.com/Errayse/Gera) · Рабочая папка: `/workspace/ai-bevy-engine/` · Статус: **Фундамент (Этапы 1–4) работает (31/31 тестов), утверждена архитектура Gera v2 (с нуля, zero Bevy) → следующий шаг: Этап 5 (удаление Bevy и запуск `gera-ecs`)** (23 декабря 2026)

---

## Почему Gera v2 строится с нуля (отказ от Bevy)

На Этапах 1–4 мы сознательно изолировали Bevy `0.20.1` в единственном файле `crates/gera-core/src/bevy_adapter.rs`. Даже 5 минимальных headless-субкрейтов Bevy потянули **15 пакетов `bevy_*`** (включая тяжёлые proc-macro `bevy_reflect_derive` и `bevy_ecs_macros`), а полный стек Bevy даёт избыточный расход RAM, медленную компиляцию и регулярные breaking changes.

Благодаря изначальной изоляции **5 из 7 крейтов (`gera-schema`, `gera-scene`, `gera-inspect`, `gera-test`, `gera-cli`) уже имеют 0 зависимостей от Bevy**, а `gera-headless` использует только `bevy_math`. На **Этапе 5** мы хирургически заменим `bevy_adapter.rs` на собственное сверхлёгкое ядро `gera-ecs` + `gera-jobs` + `gera-math`, сохранив 100% уже написанной и протестированной AI-инфраструктуры.

---

## Выбор стека и ключевые решения (`research/06-from-scratch-aaa-architecture.md`)

- **Язык:** **Rust (Edition 2024, `rustc >= 1.97`)** с `unsafe_code = "forbid"` по умолчанию. Локальный контролируемый `unsafe` (под Miri и с `// SAFETY:`) допускается только в `gera-ecs` (64B-выровненные SoA-таблицы), `gera-rhi` (Vulkan FFI) и C-ABI мостах (опциональный JoltPhysics / hot-reload `cdylib`). Это даёт производительность C/C++ без UB и гонок данных в коде, который генерируют ИИ-агенты.
- **Ядро (`gera-math` + `gera-jobs` + `gera-ecs`):** `glam` SIMD + `f64` мировые координаты; гибридный Archetype SoA + Sparse-Set ECS без аллокаций в hot-loop; детерминированный DAG-планировщик систем с рандомизацией порядка (`--randomize-schedule`); лёгкий lock-free work-stealing пул потоков.
- **ААА-рендер (`gera-rhi` + `gera-render` + `gera-headless`):** двухслойный RHI — **Native Vulkan 1.4 Bindless (`ash` + `gpu-allocator`)** для GPU-Driven рендера (Two-Pass Hi-Z Culling, Multi-Draw Indirect, Meshlets + DAG Cluster LOD, 64-bit Visibility Buffer, PBR, VSM, DDGI/SDFGI, AgX HDR) + **Portable/Headless (`wgpu` + CPU Lavapipe)** для мгновенных 4-ракурсных `quad` скриншотов ИИ без видеокарты.
- **ААА-подсистемы:** zero-copy бинарные ассеты `.gpk` (`rkyv` + `mmap`, `gera-assets`), нативный мост к Sculta без GPL-линковки (`gera-sculta`), детерминированная физика (`gera-physics`: Rapier3D по умолчанию + опция JoltPhysics C-ABI), GPU-скиннинг/IK (`gera-anim`), lock-free 3D-аудио (`gera-audio`), открытые миры с floating-origin и NavMesh (`gera-world`), декларативные механики + Luau/WASM/C-ABI hot-reload (`gera-mechanics`), собственный UDP/QUIC мультиплеер (`gera-net`), GPU Flexbox/MSDF UI (`gera-ui`) и JSON-профилировщик `gera bench`.

---

## Что уже работает и протестировано сейчас (31/31 тестов)

- **Декларативные схемы и мгновенная валидация (`gera-schema`):** JSON/RON, `#[serde(deny_unknown_fields)]`, парсер семантических селекторов (`@name`, `tag:`, `has:`, `near(...)`, `and`/`or`/`not`), JSON Schema Draft 2020-12, валидация за **~1.3–1.7 мс**.
- **Сцены и реляционное размещение (`gera-scene`):** спаун примитивов, камер (`look_at: "@name"`) и света, точное AABB-размещение `place.on` с топосортировкой Кана и детекцией циклов, префабы (`PrefabRegistry`), атомарные патчи (`ScenePatch`).
- **Delta-first инспекция и пространственный граф (`gera-inspect`):** `GeraInspector`, `gera.observe` (только изменившиеся поля), `lint_spatial` (`INTERSECTING`/`CONTACT`/`NEAR_GAP`/`DISJOINT`), чекпоинты `snapshot`/`restore`, JSON-RPC 2.0 + zero-dep HTTP/1.1 сервер.
- **Автономный CPU headless-рендер (`gera-headless`):** offscreen-рендер на `wgpu` + Vulkan Lavapipe (`llvmpipe`) без X11/GPU — режимы `single` и 4-ракурсный `quad` (front/right/top/iso, 800×600 RGBA PNG) + JSON-манифест видимых сущностей и их 2D bboxes.
- **Детерминированный тест-раннер (`gera-test`):** декларативные `.test.json`, инъекция ввода, 7 типов ассертов, `--randomize-schedule` и pure-Rust сравнение PNG (`MAE`, `RMSE`, `PSNR`, `SSIM`, diff-PNG).
- **CLI (`gera-cli`):** `gera spec`, `gera validate`, `gera schema-export`, `gera run`, `gera inspect`, `gera render`, `gera test`.

---

## Структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                                  # Cargo workspace (Edition 2024, mold, строгий clippy)
├── README.md                                   # Обзор Gera v2, архитектура, статус и дорожная карта
├── research/
│   ├── 01-bevy-analysis.md                     # Исторический аудит Bevy (v1)
│   ├── 02-sculta-and-ai-native.md              # Разбор Sculta и AI-native паттернов
│   ├── 03-phase2-schema-and-build.md           # Схемы и ускорение сборки Rust
│   ├── 04-phase3-core-and-scene.md             # Изоляция ядра и детерминизм
│   ├── 05-phase4-inspect-headless-test.md      # Инспекция, Lavapipe headless и Golden PNG
│   └── 06-from-scratch-aaa-architecture.md     # Исследование Gera v2: выбор стека и ААА с нуля
├── spec/
│   ├── 01-architecture.md                      # Полная 5-слойная спецификация Gera v2 (zero Bevy)
│   └── 02-roadmap.md                           # Дорожная карта Этапы 1–10
├── schemas/                                    # Экспортированные JSON Schema Draft 2020-12
├── examples/                                   # Примеры сцен и декларативных тестов
└── crates/
    ├── gera-schema/                            # [Готово, 0 Bevy] Схемы, селекторы, валидатор
    ├── gera-core/                              # [Готово → Этап 5: переход на gera-ecs]
    ├── gera-scene/                             # [Готово, 0 Bevy] Спаун, place.on, префабы, патчи
    ├── gera-inspect/                           # [Готово, 0 Bevy] JSON-RPC 2.0, observe, lint_spatial
    ├── gera-headless/                          # [Готово → Этап 5: bevy_math → gera-math]
    ├── gera-test/                              # [Готово, 0 Bevy] Тест-раннер + Golden PNG diff
    └── gera-cli/                               # [Готово, 0 Bevy] Единая утилита gera
```

---

## Быстрый старт и проверки

```bash
# Прогнать все тесты и строгий clippy
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Валидация сцены (~1.3 мс)
cargo run -p gera-cli -- validate examples/minimal_scene.json

# Headless-симуляция 60 тиков с фиксированным seed
cargo run -p gera-cli -- run examples/minimal_scene.json --ticks 60 --seed 42 --json

# 4-ракурсный CPU offscreen-рендер (Lavapipe) + JSON-манифест
cargo run -p gera-cli -- render examples/minimal_scene.json --view quad --out /tmp/quad.png

# Детерминированный тест с рандомизацией расписания
cargo run -p gera-cli -- test examples/minimal_scene.test.json --randomize-schedule --json
```

---

## Дорожная карта Gera v2

| Этап | Содержание | Статус |
|---|---|---|
| **1–4** | Фундамент AI-Native (`gera-schema`, `gera-core`, `gera-scene`, `gera-inspect`, `gera-headless`, `gera-test`, `gera-cli`, 31/31 тестов) | ✅ Завершено (сохраняется) |
| **5** | **Отвязка от Bevy:** собственное ядро `gera-math`, `gera-jobs`, `gera-ecs` (SoA + Sparse-Set + DAG), `gera bench` (замер ДО/ПОСЛЕ) | 🔜 Следующий |
| **6** | **ААА-рендер:** двухслойный `gera-rhi` (Vulkan 1.4 Bindless `ash` + `wgpu`/Lavapipe) и GPU-Driven `gera-render` (Visibility Buffer, Meshlets, Hi-Z Culling, PBR, тени) | 📋 План |
| **7** | **Ассеты и Sculta:** zero-copy `gera-assets` (`.gpk` на `rkyv`+`mmap`, KTX2, `io_uring` стриминг) и `gera-sculta` (CLI/MCP + SHA-256 кэш) | 📋 План |
| **8** | **Геймплейные ААА-подсистемы:** `gera-physics` (Rapier3D + опция Jolt C-ABI), `gera-anim` (GPU-скиннинг/IK), `gera-audio` (lock-free 3D/HRTF), `gera-mechanics` (+ hot-reload скрипты) | 📋 План |
| **9** | **Открытые миры и свет:** `gera-world` (`f64` floating-origin, chunk streaming, HLOD, NavMesh) + VSM, DDGI/SDFGI, volumetrics, AgX HDR, апскейлинг | 📋 План |
| **10** | **Сеть, UI и MCP:** `gera-net` (свой UDP/QUIC + delta + prediction), `gera-ui` (GPU Flexbox/MSDF), `gera-mcp` и эталонная ААА-демо-сцена | 📋 План |

Подробные спецификации: [`research/06-from-scratch-aaa-architecture.md`](research/06-from-scratch-aaa-architecture.md), [`spec/01-architecture.md`](spec/01-architecture.md), [`spec/02-roadmap.md`](spec/02-roadmap.md).
