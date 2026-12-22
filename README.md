# Gera — AI-Native игровой движок на базе Bevy (Rust)

**Gera** — высокопроизводительный игровой движок на Rust поверх **Bevy (`0.20.1`)**, спроектированный специально для того, чтобы ИИ-агенты могли **предсказуемо, быстро и без бойлерплейта** собирать, инспектировать, рендерить и тестировать полноценные игры (включая 3D-ассеты Sculta и мультиплеер).

> Репозиторий: [Errayse/Gera](https://github.com/Errayse/Gera) · Рабочая папка: `/workspace/ai-bevy-engine/` · Статус: **Этап 4 завершён** (22 декабря 2026)

---

## Зачем нужен Gera

- **Изоляция Bevy:** вся нестабильность минорных версий Bevy `0.20.1` спрятана внутри приватного модуля `gera_core::bevy_adapter` поверх минимальных headless-субкрейтов (`bevy_app`, `bevy_ecs`, `bevy_time`, `bevy_transform`, `bevy_math`) без `WinitPlugin`/X11/Wayland. В публичный API `gera-core` не протекает ни один тип Bevy, а `gera-schema`, `gera-scene` и `gera-inspect` имеют **0 прямых зависимостей от Bevy**.
- **Декларативность по умолчанию (Data-First):** сцены, расстановка объектов, 3D-модели Sculta, префабы, патчи сцен, механики, тесты и сетевые аннотации описываются в JSON или RON, валидируются за ~1.7 мс и не требуют перекомпиляции Rust.
- **Семантическая адресация:** сущности адресуются по стабильным именам и предикатам (`@player`, `tag:enemy`, `has:health`, `near(@player, 5.0)`, `and`/`or`/`not`) через `SemanticRegistry` вместо числовых ECS ID.
- **Реляционное AABB-размещение и пространственный граф контактов:** `place: { "on": "@floor", "align": "center", "offset": [0, 0, 0] }` с топологической сортировкой цепочек зависимостей + `lint_spatial` (`INTERSECTING`/`CONTACT`/`NEAR_GAP`/`DISJOINT`) исключают висящие в воздухе и пересекающиеся объекты.
- **Delta-first инспекция и BRP JSON-RPC 2.0:** `gera-inspect` возвращает только изменившиеся сущности и поля (`gera.observe`), поддерживает транзакционные чекпоинты (`gera.snapshot`/`gera.restore`), алиасы Bevy Remote Protocol (`world.*`, `rpc.discover`) и zero-dep HTTP/1.1 сервер.
- **Автономный offscreen-рендер на CPU (Lavapipe):** `gera-headless` рендерит `WorldSnapshot` на `wgpu 30` + Vulkan (`llvmpipe`) + WGSL без X11/GPU — как с именованной камеры, так и в 4-ракурсный 2×2 **`quad`** контакт-лист с JSON-манифестом (фрустум + 2D screen-space bboxes).
- **Детерминированные тесты и Schedule Randomization:** `gera-test` прогоняет декларативные `.test.json` с инъекцией ввода, пространственными ассертами, нативной рандомизацией расписания Bevy 0.20.1 (`--randomize-schedule`) и pure-Rust Golden PNG diff (`MAE`/`RMSE`/`PSNR`/`SSIM`).

---

## Структура репозитория

```text
/workspace/ai-bevy-engine/
├── Cargo.toml                         # Cargo workspace (resolver 2, Rust Edition 2024, строгий clippy)
├── .cargo/config.toml                 # Быстрая сборка: clang + mold (Linux x86_64)
├── crates/
│   ├── gera-schema/                   # Слой 2: декларативные типы, парсер селекторов, JSON Schema, валидатор (0 deps Bevy)
│   ├── gera-core/                     # Слой 1: детерминированный headless-фасад над Bevy 0.20.1, FixedClock, WorldRng, ввод, механики, чекпоинты
│   ├── gera-scene/                    # Слой 2: AABB-размещение, префабы, патчи, загрузчик SceneSpec (0 deps Bevy)
│   ├── gera-inspect/                  # Слой 3: delta-first GeraInspector, Spatial Contact Graph, BRP JSON-RPC 2.0, HTTP/1.1 (0 deps Bevy)
│   ├── gera-headless/                 # Слой 3: автономный wgpu 30 + Lavapipe + WGSL offscreen-рендерер (single + 4-view quad + manifest)
│   ├── gera-test/                     # Слой 4: раннер .test.json, --randomize-schedule, pure-Rust Golden PNG diff (MAE/RMSE/PSNR/SSIM)
│   └── gera-cli/                      # Единый CLI `gera`: spec, validate, run, inspect, render, test, schema-export
├── schemas/                           # Экспортированные Draft 2020-12 JSON Schema
│   ├── project.schema.json
│   ├── scene.schema.json
│   └── test.schema.json
├── examples/
│   ├── minimal_scene.json             # Эталонная валидная сцена (пол + игрок + механика move_forward)
│   ├── minimal_scene.test.json        # Эталонный декларативный тест с инъекцией ввода и пространственными ассертами
│   └── invalid_scene.json             # Пример невалидной сцены для проверки диагностик
├── research/                          # Предпроектные исследования по этапам
│   ├── 01-bevy-analysis.md
│   ├── 02-sculta-and-ai-native.md
│   ├── 03-phase2-schema-and-build.md
│   ├── 04-phase3-core-and-scene.md
│   └── 05-phase4-inspect-headless-test.md
└── spec/
    ├── 01-architecture.md             # Архитектурная спецификация (6 слоёв, протоколы, инварианты)
    └── 02-roadmap.md                  # План разработки по этапам с DoD
```

---

## Быстрый старт и команды CLI

```bash
# 1. Полная проверка воркспейса (31 тест + строгий clippy с 0 предупреждений)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# 2. Мгновенная статическая валидация (без старта Bevy/wgpu, --quiet = 0 токенов при успехе)
cargo run -p gera-cli -- validate examples/minimal_scene.json --quiet
cargo run -p gera-cli -- validate examples/minimal_scene.test.json --quiet

# 3. Детерминированный headless-прогон сцены
cargo run -p gera-cli -- run examples/minimal_scene.json --ticks 60 --seed 42

# 4. Delta-first инспекция ECS и пространственный линтер (или JSON-RPC 2.0 HTTP-сервер)
cargo run -p gera-cli -- inspect examples/minimal_scene.json --selector tag:actor --ticks 10 --since-tick 0 --json
cargo run -p gera-cli -- inspect examples/minimal_scene.json --lint-spatial --json
cargo run -p gera-cli -- inspect examples/minimal_scene.json --serve 127.0.0.1:15702

# 5. Offscreen-рендер на CPU (Lavapipe / Vulkan) — одиночная камера или 4-ракурсный quad + манифест
cargo run -p gera-cli -- render examples/minimal_scene.json --view quad --out /tmp/quad.png --manifest /tmp/quad.json
cargo run -p gera-cli -- render examples/minimal_scene.json --camera main_cam --out /tmp/single.png

# 6. Декларативный интеграционный тест с рандомизацией расписания Bevy 0.20.1
cargo run -p gera-cli -- test examples/minimal_scene.test.json --randomize-schedule --json

# 7. Компактная справка и экспорт JSON Schema
cargo run -p gera-cli -- spec --topic selectors
cargo run -p gera-cli -- schema-export --out-dir schemas
```

---

## Текущий прогресс (по `spec/02-roadmap.md`)

| Этап | Содержание | Статус |
|---|---|---|
| **Этап 1** | Исследование Bevy 0.20.1, Sculta, архитектура и план | Завершён |
| **Этап 2** | `gera-schema` + `gera-cli` (`spec`, `validate`, `schema-export`) + быстрая сборка | Завершён |
| **Этап 3** | `gera-core` (headless Bevy 0.20.1, детерминизм) + `gera-scene` (AABB-размещение, префабы, патчи) | Завершён |
| **Этап 4** | `gera-inspect` (delta-first, BRP JSON-RPC, Spatial Contact Graph) + `gera-headless` (`wgpu 30`/Lavapipe) + `gera-test` (`--randomize-schedule`, Golden PNG diff) | **Завершён (31/31 тест, 0 clippy warnings)** |
| **Этап 5** | `gera-sculta` (SHA-256 GLB-кэш, без GPL) + `gera-mechanics` | Следующий шаг |
| **Этап 6** | `gera-net` (декларативный мультиплеер на `bevy_replicon`, in-memory транспорт) | Запланирован |
| **Этап 7** | Полировка AI-UX, эталонные игры-бенчмарки, опциональный `gera-mcp` | Запланирован |

---

## Лицензия

Двойная лицензия **MIT OR Apache-2.0** (аналогично Bevy). Интеграция со Sculta (GPL-3.0) на Этапе 5 выполняется строго через внешний процесс CLI/MCP без линковки в код движка.
