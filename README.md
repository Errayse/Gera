# Gera — AI-Native игровой движок на базе Bevy (Rust)

**Gera** — высокопроизводительный игровой движок на Rust поверх **Bevy (`0.20.1`)**, спроектированный специально для того, чтобы ИИ-агенты могли **предсказуемо, быстро и без бойлерплейта** собирать, инспектировать, рендерить и тестировать полноценные игры (включая 3D-ассеты Sculta и мультиплеер).

> Репозиторий: [Errayse/Gera](https://github.com/Errayse/Gera) · Рабочая папка: `/workspace/ai-bevy-engine/` · Статус: **Этап 2 завершён** (21 декабря 2026)

---

## Зачем нужен Gera

- **Изоляция Bevy:** вся нестабильность минорных версий Bevy спрятана внутри адаптера `gera-core`. Пользовательские проекты и декларативные крейты (`gera-schema`, `gera-cli`) не зависят от Bevy.
- **Декларативность по умолчанию (Data-First):** сцены, расстановка объектов, 3D-модели Sculta, механики, тесты и сетевые аннотации описываются в JSON или RON, проверяются за ~1.3 мс и не требуют перекомпиляции Rust.
- **Семантическая адресация:** сущности адресуются по стабильным именам и предикатам (`@player`, `tag:enemy`, `has:health`, `near(@player, 5.0)`, `and`/`or`/`not`) вместо числовых ECS ID.
- **Реляционное размещение:** `place: { "on": "@floor", "align": "center" }` исключает висящие в воздухе и пересекающиеся объекты.
- **AI-friendly диагностики и токен-экономия:** строгие схемы (`deny_unknown_fields`), Draft 2020-12 JSON Schema, машинные коды ошибок с `path` и `hint`, режим `--quiet` (0 токенов при успехе) и тематическая справка `gera spec --topic <domain>`.
- **Детерминизм и headless-верификация:** фиксированный шаг, сидированный RNG, Lavapipe (CPU Vulkan) для headless-рендера и JSON-инспекция ECS (Этапы 3–4).
- **Нативная интеграция со Sculta без GPL-линковки:** внешний CLI/MCP-процесс + SHA-256 кэш `.glb` (Y-up).

---

## Структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                         # Cargo workspace (resolver 2, Rust Edition 2024, строгий clippy)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-schema/                   # Декларативные типы, парсер селекторов, JSON Schema, валидатор (0 зависимостей от Bevy)
│   └── gera-cli/                      # Бинарник gera: spec, validate, schema-export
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
│   └── 03-phase2-schema-and-build.md  # Выбор стека схем (serde+schemars 1.2+ron) и пресетов сборки (mold)
└── spec/
    ├── 01-architecture.md             # 4-слойная архитектура на 10 крейтах
    └── 02-roadmap.md                  # Поэтапный план реализации (Этапы 1–7) с DoD
```

---

## Что реализовано на Этапе 2

### 1. Среда разработки и быстрая сборка
- Установлен `rustup 1.29.4`, стабильный тулчейн **Rust `1.100.1`** (Edition 2024, перекрывает MSRV Bevy `0.20.1` = `1.97.1`).
- Настроен быстрый параллельный линковщик **`mold 2.37.1`** через `clang` в `.cargo/config.toml`, плюс `[profile.dev.package."*"] opt-level = 1` и `split-debuginfo = "unpacked"`.
- Установлены `mesa-vulkan-drivers` и `vulkan-tools`: софтверный Vulkan-рендерер **Lavapipe (`llvmpipe`, Vulkan 1.4.305, `VK_EXT_headless_surface`)** активен и готов к headless-рендеру Bevy/wgpu на Этапе 4.
- Включены строгие workspace-линты: `unsafe_code = "forbid"`, `clippy::unwrap_used = "deny"`, `clippy::panic_in_result_fn = "deny"`, `clippy::wildcard_imports = "deny"`.

### 2. Крейт `gera-schema` (0 зависимостей от Bevy)
- **Спецификации (`src/types.rs`):** `ProjectSpec`, `SceneSpec`, `EntitySpec`, `TransformSpec`, `PlaceSpec` (`on`, `align`, `offset`), `MeshSpec` (примитивы `box`/`sphere`/`cylinder`/`capsule`/`plane`, `sculta:`, `gltf`), `MaterialSpec`, `ColliderSpec`, `LightSpec`, `CameraSpec`, `MechanicSpec` (`TriggerSpec` + `ActionSpec`), `NetEntitySpec` (`sync`, `authority`, `interpolation`), `TestSpec` (тики, инъекция ввода, ECS/пространственные ассерты). Все структуры используют `#[serde(deny_unknown_fields)]`.
- **Загрузка JSON и RON (`src/lib.rs`):** единые загрузчики `load_scene_*`, `load_project_*`, `load_test_*`.
- **Семантические селекторы (`src/selector.rs`):** полноценный лексер, рекурсивный парсер, AST и `Display` для `@name`, `tag:<tag>`, `has:<component>`, `near(<selector>, <radius>)`, скобок и комбинаторов `not` > `and` > `or`.
- **Генерация JSON Schema (`schemars 1.2`):** `project_json_schema()`, `scene_json_schema()`, `test_json_schema()` (Draft 2020-12), экспортированы в `schemas/*.schema.json`.
- **Статический валидатор (`src/validate.rs`):** проверяет уникальность и синтаксис `@name`/тегов, существование целей `place.on`, циклы размещения (`@a -> @b -> @a`), синтаксис и ссылки всех селекторов, валидность `sculta:` URI/параметров/LOD, параметры мешей/света/камер/механик/мультиплеера и тестов. Возвращает структурированный `ValidationReport` с кодами ошибок (`E_*` / `W_*`), путями и подсказками `hint`.

### 3. Крейт `gera-cli` (бинарник `gera`)
- `gera spec [--topic all|scene|mechanics|selectors|net|test|sculta] [--json-schema]` — компактная справка для LLM-контекста или полная JSON Schema.
- `gera validate <path> [--kind auto|scene|project|test] [--json] [--quiet]` — статическая валидация за **~1.3 мс** (код `0` при успехе, `1` при ошибках валидации, `2` при ошибках парсинга/IO; с `--quiet` выводит 0 байт при успехе).
- `gera schema-export --out-dir schemas` — регенерация актуальных JSON Schema напрямую из Rust-типов.

---

## Быстрый старт и команды

```bash
# Убедиться, что rustup в PATH
export PATH="$HOME/.cargo/bin:$PATH"

# Сборка, тесты и строгий clippy
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --bin gera

# Компактная справка для ИИ-агента
./target/debug/gera spec --topic selectors
./target/debug/gera spec --topic scene --json-schema

# Валидация валидной и невалидной сцен
./target/debug/gera validate examples/minimal_scene.json
./target/debug/gera validate examples/minimal_scene.json --quiet
./target/debug/gera validate examples/invalid_scene.json --json

# Экспорт JSON Schema
./target/debug/gera schema-export --out-dir schemas
```

---

## Результаты проверок (Этап 2)

| Проверка | Результат |
| :--- | :--- |
| `cargo test --workspace` | **7 passed, 0 failed** (`gera-schema`: селекторы, JSON/RON roundtrip, коды ошибок, циклы `place.on`, JSON Schema, `TestSpec`) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **0 warnings, 0 errors** |
| `gera validate examples/minimal_scene.json` | **медиана 1.29 мс** (цель `< 100 мс`), `rc=0`, `--quiet` = 0 байт |
| `gera validate examples/invalid_scene.json --json` | `rc=1`, 13 структурированных ошибок + 1 предупреждение с `path` и `hint` |
| `vulkaninfo --summary` | `GPU0: llvmpipe (LLVM 19.1.7, 256 bits)`, Vulkan 1.4.305 (Lavapipe готов) |

---

## Карта крейтов и прогресс по этапам

| Этап | Крейты / артефакты | Статус |
| :--- | :--- | :--- |
| **Этап 1** | Исследование Bevy `0.20.1` & Sculta, архитектура, дорожная карта | Завершён |
| **Этап 2** | Среда (Rust `1.100.1`, `mold`, Lavapipe), workspace, `gera-schema`, `gera-cli`, `schemas/`, `examples/` | **Завершён** |
| **Этап 3** | `gera-core` (адаптер Bevy `0.20.1`, `FixedClock`, `WorldRng`, `SemanticRegistry`) + `gera-scene` (реляционное размещение AABB) | Следующий |
| **Этап 4** | `gera-inspect` (JSON-RPC/BRP + delta-diff), `gera-headless` (quad PNG на Lavapipe), `gera-test` (contact-lint) | Запланирован |
| **Этап 5** | `gera-sculta` (CLI/MCP-мост + SHA-256 кэш GLB), `gera-mechanics` (триггеры/действия/ввод) | Запланирован |
| **Этап 6** | `gera-net` (декларативный мультиплеер на `bevy_replicon` + in-memory транспорт для автотестов) | Запланирован |
| **Этап 7** | Полировка AI-UX, эталонные 3D/мультиплеер игры-бенчмарки, опциональный `gera-mcp` | Запланирован |
