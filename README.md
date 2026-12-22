# Gera — AI-Native игровой движок на базе Bevy (Rust)

**Gera** — высокопроизводительный игровой движок на Rust поверх **Bevy (`0.20.1`)**, спроектированный специально для того, чтобы ИИ-агенты могли **предсказуемо, быстро и без бойлерплейта** собирать, инспектировать, рендерить и тестировать полноценные игры (включая 3D-ассеты Sculta и мультиплеер).

> Репозиторий: [Errayse/Gera](https://github.com/Errayse/Gera) · Рабочая папка: `/workspace/ai-bevy-engine/` · Статус: **Этап 3 завершён** (22 декабря 2026)

---

## Зачем нужен Gera

- **Изоляция Bevy:** вся нестабильность минорных версий Bevy `0.20.1` спрятана внутри приватного модуля `gera_core::bevy_adapter` поверх минимальных headless-субкрейтов (`bevy_app`, `bevy_ecs`, `bevy_time`, `bevy_transform`, `bevy_math`) без `WinitPlugin`/X11/Wayland. В публичный API `gera-core` не протекает ни один тип Bevy, а `gera-schema` и `gera-scene` имеют **0 прямых зависимостей от Bevy**.
- **Декларативность по умолчанию (Data-First):** сцены, расстановка объектов, 3D-модели Sculta, префабы, патчи сцен, механики, тесты и сетевые аннотации описываются в JSON или RON, валидируются за ~1.7 мс и не требуют перекомпиляции Rust.
- **Семантическая адресация:** сущности адресуются по стабильным именам и предикатам (`@player`, `tag:enemy`, `has:health`, `near(@player, 5.0)`, `and`/`or`/`not`) через `SemanticRegistry` вместо числовых ECS ID.
- **Реляционное AABB-размещение:** `place: { "on": "@floor", "align": "center", "offset": [0, 0, 0] }` с топологической сортировкой цепочек зависимостей (`@lamp -> @table -> @floor`) и детекцией циклов исключает висящие в воздухе и пересекающиеся объекты.
- **Детерминизм и побитовая воспроизводимость:** `FixedClock` + `TimeUpdateStrategy::ManualDuration` + последовательный `FixedUpdate` пайплайн + сидированный `WorldRng` (`rand_chacha::ChaCha8Rng` с `fork(label)`) гарантируют побитово идентичные (`f32::to_bits()`) симуляции между запусками и платформами.
- **AI-friendly диагностики и токен-экономия:** строгие схемы (`deny_unknown_fields`), Draft 2020-12 JSON Schema, машинные коды ошибок с `path` и `hint`, режим `--quiet` (0 токенов при успехе), декларативные `ScenePatch` и тематическая справка `gera spec --topic <domain>`.
- **Нативная интеграция со Sculta без GPL-линковки:** внешний CLI/MCP-процесс + SHA-256 кэш `.glb` (Y-up, Этап 5).

---

## Структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                         # Cargo workspace (resolver 2, Rust Edition 2024, строгий clippy)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-schema/                   # Слой 2: декларативные типы, парсер селекторов, JSON Schema, валидатор (0 deps Bevy)
│   ├── gera-core/                     # Слой 1: headless-адаптер Bevy 0.20.1, GeraApp, FixedClock, WorldRng, SemanticRegistry
│   ├── gera-scene/                    # Слой 2: загрузчик сцен, реляционное AABB-размещение, префабы, патчи (0 прямых deps Bevy)
│   └── gera-cli/                      # Слой 4: бинарник gera (spec, validate, run, schema-export)
├── schemas/                           # Автогенерируемые Draft 2020-12 JSON Schema
│   ├── project.schema.json
│   ├── scene.schema.json
│   └── test.schema.json
├── examples/
│   ├── minimal_scene.json             # Валидная 3D-сцена (@floor, @player, place.on, sculta:, net, mechanics)
│   └── invalid_scene.json             # Демо-сцена с 13 намеренными ошибками и 1 предупреждением
├── research/
│   ├── 01-bevy-analysis.md            # Аудит среды, разбор Bevy 0.20.1 и матрица болей ИИ-агентов
│   ├── 02-sculta-and-ai-native.md     # Анализ Sculta (GPL-изоляция, селекторы, quad-рендер, observe)
│   ├── 03-phase2-schema-and-build.md  # Выбор стека схем (serde+schemars 1.2+ron) и пресетов сборки (mold)
│   └── 04-phase3-core-and-scene.md    # Headless субкрейты Bevy 0.20.1, детерминизм, ChaCha8Rng, AABB-размещение, патчи
└── spec/
    ├── 01-architecture.md             # 4-слойная архитектура на 10 крейтах
    └── 02-roadmap.md                  # Поэтапный план реализации (Этапы 1–7) с DoD
```

---

## Реализованные крейты (Этапы 2–3)

### 1. `gera-schema` (0 зависимостей от Bevy)
- **Спецификации (`src/types.rs`):** `ProjectSpec`, `SceneSpec`, `EntitySpec`, `TransformSpec`, `PlaceSpec`, `MeshSpec` (`box`/`sphere`/`cylinder`/`capsule`/`plane`/`sculta`/`gltf`), `MaterialSpec`, `ColliderSpec`, `LightSpec`, `CameraSpec`, `MechanicSpec`, `NetEntitySpec`, `TestSpec`. Все структуры с `#[serde(deny_unknown_fields)]`.
- **Семантические селекторы (`src/selector.rs`):** парсер и AST для `@name`, `tag:<tag>`, `has:<component>`, `near(<selector>, <radius>)`, `not`, `and`, `or`.
- **JSON Schema и валидатор (`src/validate.rs`):** экспорт Draft 2020-12 JSON Schema (`schemars 1.2`) и статическая валидация ссылок, циклов размещения, селекторов и `sculta:` URI с кодами `E_*` / `W_*`, `path` и `hint`.

### 2. `gera-core` (Слой 1 — полная изоляция Bevy `0.20.1`)
- **Приватный `bevy_adapter`:** собран напрямую поверх субкрейтов `bevy_app`, `bevy_ecs`, `bevy_time`, `bevy_transform`, `bevy_math` `0.20.1` без `WinitPlugin`, X11/Wayland и `wgpu`. Ни один тип Bevy не экспортируется в публичный API.
- **Стабильный фасад `GeraApp`:** `headless(GeraConfig)`, `spawn_entity`, `despawn_entity`, `set_entity_transform`, `set_entity_velocity`, `set_entity_component`, `spawn_camera`, `spawn_light`, `step_tick`, `step_ticks(n)`, `query_selector(&Selector)`, `entity_by_name`, `entity_snapshot`, `snapshot() -> WorldSnapshot`, `clock()`, `rng()`, `registry()`.
- **Детерминированный `FixedUpdate` пайплайн:** `TimeUpdateStrategy::ManualDuration` с идентичным шагом для `Time<Fixed>`, последовательная цепочка систем (`advance_fixed_clock` → `integrate_kinematics` → `sync_world_aabbs_and_registry`) и синхронизация `GlobalTransform`.
- **`FixedClock` и `WorldRng`:** точный счётчик тиков `tick` / `dt_secs` / `elapsed_secs` и кроссплатформенный `ChaCha8Rng` с `next_u64`, `next_f32`, `range_f32` и независимым `fork(label)`.
- **`SemanticRegistry`:** детерминированный индекс (`BTreeMap`/`BTreeSet`) для `@name`, `tag:*`, `has:*` и динамических пространственных запросов `near(selector, radius)`.

### 3. `gera-scene` (Слой 2 — 0 прямых зависимостей от Bevy)
- **Загрузка `SceneSpec` (`src/loader.rs`):** `spawn_scene_headless` и `load_scene_into_app` — спаун сущностей, примитивов с точным локальным AABB (с учётом `scale` и `rotation_deg`), источников света и камер с автоматическим разрешением `look_at: "@name"`.
- **Реляционное AABB-размещение (`src/placement.rs`):** топологическая сортировка Кана для цепочек `@a -> @b -> @floor`, детекция циклов (`SceneError::PlacementCycle`) и отсутствующих целей (`SceneError::MissingPlacementTarget`), точная стыковка граней по `AlignSpec` (`center`, `min_x`, `max_x`, `min_z`, `max_z`, `top`, `bottom`) и `offset` без зазора и пересечения.
- **Префабы и патчи (`src/prefab.rs`, `src/patch.rs`):** `PrefabSpec` / `PrefabRegistry` (инстанцирование с префиксом, переписыванием внутренних `@name`, смещением, тегами и переопределением компонентов) и декларативный `ScenePatch` (`AddEntity`, `RemoveEntity`, `SetTransform`, `SetPlace`, `AddTags`, `RemoveTags`, `SetComponent`, `RemoveComponent`, `SetGravity`).

### 4. `gera-cli` (бинарник `gera`)
- `gera spec [--topic all|scene|mechanics|selectors|net|test|sculta] [--json-schema]` — компактная справка или полная JSON Schema.
- `gera validate <path> [--kind auto|scene|project|test] [--json] [--quiet]` — статическая валидация за **~1.7 мс** без запуска Bevy.
- `gera run <scene> --ticks <N> [--seed <S>] [--hz <HZ>] [--json]` — валидация, headless-загрузка сцены в `GeraApp`, прогон `N` детерминированных тиков и вывод отчёта или JSON `WorldSnapshot`.
- `gera schema-export --out-dir schemas` — экспорт актуальных JSON Schema.

---

## Быстрый старт и команды проверки

```bash
# Убедиться, что rustup в PATH
export PATH="$HOME/.cargo/bin:$PATH"

# Тесты и строгий clippy по всему workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Сборка CLI
cargo build --bin gera

# Быстрая валидация без Bevy (~1.7 мс)
./target/debug/gera validate examples/minimal_scene.json
./target/debug/gera validate examples/minimal_scene.json --quiet
./target/debug/gera validate examples/invalid_scene.json --json

# Headless детерминированный прогон сцены на 60 тиков
./target/debug/gera run examples/minimal_scene.json --ticks 60 --seed 42
./target/debug/gera run examples/minimal_scene.json --ticks 60 --seed 42 --json

# Проверка изоляции gera-scene (0 прямых зависимостей от Bevy)
cargo tree -p gera-scene --depth 1
```

---

## Результаты проверок (Этап 3, 22 декабря 2026)

| Проверка | Результат |
| :--- | :--- |
| `cargo test --workspace` | **18/18 тестов пройдены** (7 `gera-schema`, 5 `gera-core`, 6 `gera-scene`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **0 warnings, 0 errors** |
| `gera run examples/minimal_scene.json --ticks 60 --seed 42 --json` | `rc=0`, `tick=60`, `elapsed_secs=1.0`, `@player.world_aabb.min.y == @floor.world_aabb.max.y == 0.0`, `main_cam.look_at == [0.0, 0.9, 0.0]` |
| `gera validate examples/minimal_scene.json --quiet` | **медиана 1.67 мс** (без запуска Bevy), `rc=0`, 0 байт |
| `cargo tree -p gera-scene --depth 1` | **0 прямых зависимостей от `bevy`** (только `gera-core`, `gera-schema`, `serde`, `serde_json`, `thiserror`) |
| `vulkaninfo --summary` | `GPU0: llvmpipe (LLVM 19.1.7, 256 bits)`, Vulkan 1.4.305 (Lavapipe готов к Этапу 4) |

---

## Карта крейтов и прогресс по этапам

| Этап | Крейты / артефакты | Статус |
| :--- | :--- | :--- |
| **Этап 1** | Исследование Bevy `0.20.1` & Sculta, архитектура, дорожная карта | Завершён |
| **Этап 2** | Среда (Rust `1.100.1`, `mold`, Lavapipe), workspace, `gera-schema`, `gera-cli`, `schemas/`, `examples/` | Завершён |
| **Этап 3** | `gera-core` (адаптер Bevy `0.20.1`, `FixedClock`, `WorldRng`, `SemanticRegistry`) + `gera-scene` (AABB-размещение, префабы, патчи) + `gera run` | **Завершён** |
| **Этап 4** | `gera-inspect` (JSON-RPC/BRP + delta-diff), `gera-headless` (quad PNG на Lavapipe), `gera-test` (contact-lint) | Следующий |
| **Этап 5** | `gera-sculta` (CLI/MCP-мост + SHA-256 кэш GLB), `gera-mechanics` (триггеры/действия/ввод) | Запланирован |
| **Этап 6** | `gera-net` (декларативный мультиплеер на `bevy_replicon` + in-memory транспорт для автотестов) | Запланирован |
| **Этап 7** | Полировка AI-UX, эталонные 3D/мультиплеер игры-бенчмарки, опциональный `gera-mcp` | Запланирован |
