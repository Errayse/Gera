# Спецификация 02: Поэтапный план реализации (Roadmap) Gera

Дата: **21 декабря 2026**.  
Принцип разработки: каждый этап заканчивается **работающим, проверяемым артефактом** с автоматическими тестами (DoD).

---

## Этап 1. Исследование и проектирование *(ЗАВЕРШЁН)*
- Аудит локального окружения на боксе.
- Анализ Bevy `0.20.1`, Sculta `0.4.8-dev`, сетевых крейтов (`bevy_replicon`, `lightyear`).
- Оформление `README.md`, `research/01-bevy-analysis.md`, `research/02-sculta-and-ai-native.md`, `spec/01-architecture.md`, `spec/02-roadmap.md`.

---

## Этап 2. Подготовка среды, Cargo Workspace и `gera-schema` *(ЗАВЕРШЁН — 21.12.2026)*

### Предусловия окружения на боксе
- [x] Установлен `rustup 1.29.4` и стабильный тулчейн **Rust `1.100.1`** (Edition 2024, ≥ `1.97.1`).
- [x] Подключён быстрый линковщик `mold 2.37.1` (`clang 19.1.7`, `lld 19.1.7`, `pkg-config`), установлены `mesa-vulkan-drivers 25.0.7` и `vulkan-tools 1.4.304` (Lavapipe `llvmpipe` активен).
- [x] Настроен `.cargo/config.toml` с пресетами быстрой компиляции и профилями в `Cargo.toml`.

### Крейты и задачи
1. Инициализировать Cargo workspace в `/workspace/ai-bevy-engine/Cargo.toml` (resolver = 2, строгие clippy-линты по образцу Sculta: запрет `unwrap_used`, `panic_in_result_fn`, `wildcard_imports`).
2. Реализовать **`gera-schema`** (0 зависимостей от Bevy):
   - Структуры `ProjectSpec`, `SceneSpec`, `EntitySpec`, `PlaceSpec` (`on`/`align`), `MechanicSpec`, `NetEntitySpec`, `TestSpec`.
   - Парсер и AST семантических селекторов (`@name`, `tag:...`, `has:...`, `near(...)`).
   - Генерация JSON Schema (`schemars`) в `schemas/*.schema.json`.
   - Статический валидатор (проверка ссылок, уникальности имён, валидности селекторов и сетевых полей).
3. Создать минимальный **`gera-cli`** с командами `gera spec` и `gera validate`.

### Критерии готовности (DoD)
- [x] `cargo test --workspace` зелёный (7/7 тестов в `gera-schema`), `cargo clippy --workspace --all-targets -- -D warnings` — 0 предупреждений.
- [x] `gera validate examples/minimal_scene.json` отрабатывает за **1.29 мс** (медиана), возвращает `0` (`--quiet` = 0 байт); `examples/invalid_scene.json --json` возвращает `1` и структурированный JSON-отчёт (13 ошибок, 1 предупреждение).
- [x] `vulkaninfo --summary` показывает рабочий софтверный адаптер `llvmpipe (LLVM 19.1.7, 256 bits)` (Vulkan 1.4.305).

---

## Этап 3. Ядро, адаптер Bevy 0.20 и декларативные сцены (`gera-core` + `gera-scene`) *(ЗАВЕРШЁН — 22.12.2026)*

### Крейты и задачи
1. **`gera-core`:**
   - Внутренний изолированный модуль `bevy_adapter` поверх `bevy 0.20.1` (без `WinitPlugin` в headless-режиме).
   - Стабильный фасад `GeraApp`, `FixedClock`, сидированный `WorldRng`, `SemanticRegistry` (маппинг `@name` и `tag:*` ↔ Bevy `Entity`).
2. **`gera-scene`:**
   - Загрузка `SceneSpec` → спаун сущностей, примитивов, камер, света, базовых компонентов.
   - Реализация **реляционного размещения** (`on: "@floor"`, `align`, `offset`) по AABB.
   - Поддержка префабов и патчей сцен.

### Критерии готовности (DoD)
- [x] `cargo test --workspace` зелёный (**18/18 тестов**: 7 в `gera-schema`, 5 в `gera-core`, 6 в `gera-scene`), `cargo clippy --workspace --all-targets -- -D warnings` — **0 предупреждений**.
- [x] Headless-запуск `examples/minimal_scene.json` на 60 детерминированных тиков с фиксированным `dt` и `seed` (включая `gera run examples/minimal_scene.json --ticks 60 --seed 42 --json`), при этом `gera validate` остаётся сверхбыстрым (**медиана 1.67 мс**, без инициализации Bevy).
- [x] Тест побитовой воспроизводимости (`to_bits()`) между двумя прогонами с одним `seed` (с движением, гравитацией и `WorldRng` / `fork`) — 100% побитовое совпадение.
- [x] Тесты реляционного размещения по AABB: `@player` с `on: "@floor"` встаёт ровно на верхнюю грань `@floor` (`gap = 0.0`, без пересечения), цепочка `@lamp -> @table -> @floor` (топосорт Кана), детекция циклов и отсутствующих целей, плюс тесты селекторов (`@name`, `tag:`, `has:`, `near(...)`, `and`/`or`/`not`), префабов (`PrefabRegistry`) и патчей сцен (`ScenePatch`).
- [x] `gera-scene` имеет **0 прямых зависимостей от Bevy** (подтверждено `cargo tree -p gera-scene --depth 1`).

---

## Этап 4. Инспекция ECS, headless-рендер и автотесты (`gera-inspect` + `gera-headless` + `gera-test`) — ЗАВЕРШЁН (22.12.2026)

### Крейты и задачи
1. **`gera-core` (расширения, 100% изоляция Bevy):**
   - [x] Включена фича `debug` у `bevy_ecs = "0.20.1"`, добавлено поле `GeraConfig::schedule_shuffle_seed: Option<u64>` и `SingleThreadedExecutor` + `ScheduleBuildSettings::shuffle_seed` для нативной рандомизации расписания.
   - [x] Детерминированная инъекция ввода (`InputEvent`, `inject_input`, `active_inputs`, `input_log`) и исполнение декларативных правил `MechanicSpec` (`OnInput`/`OnTick` → `Move`, `ApplyImpulse`, `SetComponent`, `EmitEvent`).
   - [x] Передача `mesh: Option<MeshSpec>` и `material: Option<MaterialSpec>` в `EntitySpawn`/`EntitySnapshot` (заполняется в `gera-scene`).
   - [x] Транзакционные чекпоинты `WorldCheckpoint` (`save_checkpoint` / `restore_checkpoint`).
2. **`gera-inspect` (0 прямых зависимостей от Bevy):**
   - [x] Пространственный граф контактов (`ContactKind`: `Intersecting`/`Contact`/`NearGap`/`Disjoint`, `lint_spatial`).
   - [x] `GeraInspector` с `query`, delta-first `observe(since_tick, selector)`, `mutate`, `inject_input`, `step`, `snapshot`/`restore`, `lint_spatial`.
   - [x] JSON-RPC 2.0 диспетчер (`gera.*` + BRP-алиасы `world.*`, `rpc.discover`) и zero-dep HTTP/1.1 сервер на `std::net::TcpListener`.
3. **`gera-headless` (`wgpu 30.0.2` + Vulkan Lavapipe + WGSL, 0 Winit/X11):**
   - [x] Автономный offscreen-рендерер `WorldSnapshot` с буфером глубины `Depth32Float`, процедурными мешами (`Box`, `Sphere`, `Cylinder`, `Capsule`, `Plane`, AABB-прокси для `Sculta`/`Gltf`) и освещением WGSL.
   - [x] Режимы `RenderView::Single` и 4-ракурсный 2×2 **`quad`** (front/right/top/iso) + JSON `RenderManifest` с фрустум-проверкой и 2D screen-space bounding boxes.
4. **`gera-test`:**
   - [x] Раннер декларативных `.test.json` (инъекция ввода, все 7 вариантов `TestAssertSpec`, `--randomize-schedule` с проверкой детерминизма).
   - [x] Pure-Rust Golden PNG diff (`MAE`, `RMSE`, `PSNR`, `max_channel_diff`, 8×8 luminance `SSIM`, опциональный diff-PNG).
5. **`gera-cli` + `examples/minimal_scene.test.json`:**
   - [x] Добавлены команды `gera inspect`, `gera render`, `gera test`, сохранён мгновенный `gera validate` без старта Bevy/wgpu.

### Критерии готовности (DoD)
- [x] `gera render examples/minimal_scene.json --view quad --out /tmp/quad.png --manifest /tmp/quad.json` генерирует валидный 800×600 RGBA PNG (8.5 КБ) + манифест (3.3 КБ) на CPU `llvmpipe (LLVM 19.1.7, 256 bits)` (Vulkan) без X11/GPU.
- [x] `gera inspect examples/minimal_scene.json --selector tag:actor --ticks 10 --since-tick 0 --json` возвращает компактный delta-diff JSON.
- [x] `gera test examples/minimal_scene.test.json --randomize-schedule --json` прогоняет 4 прогона (baseline + 3 shuffled seeds), проверяет 7 ассертов (включая отсутствие `INTERSECTING`, `NoFloating`, `Contact`, `PositionNear` с ошибкой 0.0000 м) и подтверждает `determinism_verified: true`.
- [x] `gera-inspect` имеет **0 прямых зависимостей от Bevy** (`cargo tree -p gera-inspect --depth 1`).
- [x] `cargo test --workspace` (31/31 тест) и `cargo clippy --workspace --all-targets -- -D warnings` (0 предупреждений).

---

## Этап 5. Интеграция Sculta и декларативные механики (`gera-sculta` + `gera-mechanics`) *(СЛЕДУЮЩИЙ ШАГ)*

### Крейты и задачи
1. **`gera-sculta`:**
   - Сборка/установка нативного бинарника `sculta` (внешний процесс, без GPL-линковки).
   - SHA-256 кэширование `.sculta` → `.glb`, строгий режим `--strict --critique`, парсинг `sculta lint --json`, команда `gera sculta preview`.
2. **`gera-mechanics`:**
   - Декларативные карты ввода, базовые контроллеры движения, триггеры/действия (`on_input`, `on_collision`, `on_timer`), базовый HUD-UI и аудио-события.

### Критерии готовности (DoD)
- Сцена, использующая 3D-модель `sculta:assets/models/hero_bot.sculta`, автоматически кэшируется в GLB, загружается в Bevy в правильной ориентации (Y-up) и рендерится в `gera render --view quad`.
- Повторный запуск при неизменном `.sculta` не вызывает бинарник Sculta (cache hit).
- Мини-демка (управляемый персонаж + сбор предметов + счётчик в HUD) полностью описана декларативно и проходит `gera test`.

---

## Этап 6. Простой декларативный мультиплеер (`gera-net`)

### Крейты и задачи
1. Интеграция **`bevy_replicon`** (v0.45+) внутрь `gera-net` с изоляцией деталей транспорта.
2. Поддержка декларативной секции `"net": { "sync": [...], "authority": "server" }` и Rust-макроса `#[derive(GeraReplicated)]`.
3. Режимы запуска: `singleplayer`, `host` (listen-server), `server` (headless dedicated), `client`.
4. **In-memory детерминированный транспорт** для автотестов мультиплеера в одном процессе (с эмуляцией latency/loss).
5. Команды `gera net host|server|client` и флаг `gera test --net-clients N`.

### Критерии готовности (DoD)
- Один и тот же декларативный проект запускается в singleplayer и в режиме 1 сервер + 2 клиента без изменения логики.
- `gera test --net-clients 2` подтверждает, что ввод клиента 1 приводит к синхронизированному обновлению позиции/счёта на сервере и у клиента 2 в рамках заданного бюджета тиков.

---

## Этап 7. Полировка AI-UX, эталонная игра-бенчмарк и MCP-сервер (опционально)

### Задачи
- Оптимизация токен-бюджета `gera spec --topic` и JSON-диагностик ошибок.
- Создание 2 эталонных примеров (3D-арена со Sculta-ассетами + простая сетевая мини-игра на 2 игроков), полностью проходящих `gera validate`, `gera render --view quad` и `gera test`.
- (Опционально) тонкий MCP-сервер `gera-mcp` по образцу `sculta-mcp` (4–5 инструментов, fused 1-turn `step + observe + render`).

### Критерии готовности (DoD)
- ИИ-агент способен с нуля создать, отрендерить, проинспектировать и протестировать (включая 2-клиентский мультиплеер) простую 3D-игру через `gera`, не написав ни строчки бойлерплейта Bevy.
