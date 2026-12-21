# Спецификация 01: Архитектура игрового движка Gera

Версия спецификации: **0.1 (Этап 1)** · Дата: **21 декабря 2026**.  
Базовая версия Bevy: **`0.20.1`** (MSRV Rust `1.97.1`, изолирована в адаптере `gera-core`).

---

## 1. Архитектурные принципы

1. **Изоляция Bevy:** ни одна пользовательская игра и ни один высокоуровневый крейт (кроме адаптера внутри `gera-core`) не должен зависеть от нестабильных внутренних деталей Bevy. Обновление Bevy `0.20 → 0.21` должно требовать правок только в слое адаптера.
2. **Декларативность по умолчанию (Data-First):** 80–90% типовой игры (сцены, расстановка объектов, 3D-модели Sculta, коллизии, базовые механики, UI, аудио, сетевые поля) описывается декларативно в JSON/RON, валидируется по JSON Schema за миллисекунды и запускается **без перекомпиляции Rust**.
3. **Семантическая адресация вместо числовых ID:** сущности адресуются по стабильным именам, тегам и пространственным предикатам (`@player`, `tag:enemy`, `near(@player, 5.0)`).
4. **Детерминизм и проверяемость из коробки:** фиксированный шаг симуляции (`FixedUpdate`), сидированный RNG, встроенные headless-скриншоты, JSON-инспекция ECS и пространственный lint.
5. **Токен-экономия для ИИ-агентов:** компактные JSON-ответы, delta-first diff, «0 токенов при чистой проверке», прогрессивная справка `gera spec --topic <domain>`.

---

## 2. Слоистая структура

```text
┌─────────────────────────────────────────────────────────────────────────┐
│  Слой 4: Интерфейс для ИИ-агентов и разработчиков                       │
│  gera-cli (CLI + JSON output + fast-compile presets) · JSON Schemas     │
├─────────────────────────────────────────────────────────────────────────┤
│  Слой 3: Игровые и верификационные подсистемы Gera                      │
│  gera-scene │ gera-mechanics │ gera-net │ gera-inspect │ gera-headless  │
│  gera-test  │ gera-sculta (внешний CLI/MCP-мост к Sculta, без GPL-линк.)│
├─────────────────────────────────────────────────────────────────────────┤
│  Слой 2: Стабильный высокоуровневый фасад (gera-core)                   │
│  GeraApp · FixedClock · WorldRng · SemanticRegistry · GeraError         │
├─────────────────────────────────────────────────────────────────────────┤
│  Слой 1: Изолированный адаптер Bevy (внутренний модуль gera-core::bevy) │
│  Bevy 0.20.1 ECS · BSN · BRP · wgpu/Lavapipe · bevy_replicon 0.45       │
└─────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Граф крейтов (`crates/gera-*`)

10 сфокусированных крейтов без оверинжиниринга и без циклических зависимостей:

```text
                    gera-schema  (pure Rust, 0 зависимостей от Bevy)
                     ▲   ▲   ▲
        ┌────────────┘   │   └──────────────┐
        │                │                  │
   gera-sculta       gera-core          (JSON Schema,
  (CLI/MCP мост)   (фасад + Bevy)        валидация)
        ▲            ▲   ▲   ▲   ▲   ▲
        │     ┌──────┘   │   │   │   └──────┐
        │     │          │   │   │          │
     gera-scene   gera-mechanics │      gera-net
        ▲                ▲       │          ▲
        │       ┌────────┘       │          │
        │       │    gera-inspect┴gera-headless
        │       │          ▲         ▲
        └───────┴──────┐   │         │
                       gera-test     │
                           ▲         │
                           └───gera-cli
```

| Крейт | Ответственность |
|---|---|
| `gera-schema` | Все декларативные структуры (`ProjectSpec`, `SceneSpec`, `EntitySpec`, `MechanicSpec`, `NetSpec`, `CameraRigSpec`), генерация JSON Schema (`schemars`), парсер семантических селекторов, статический валидатор (ссылки, типы, диапазоны). **Не зависит от Bevy** — компилируется за ~1–2 сек. |
| `gera-core` | Стабильный фасад `GeraApp`, изолированный модуль `bevy_adapter` (единственное место прямого контакта с сырым Bevy 0.20 API), детерминированные часы (`FixedClock`), сидированный `WorldRng`, реестр семантических имён/тегов (`SemanticRegistry`), унифицированные ошибки. |
| `gera-scene` | Загрузка `SceneSpec` (JSON/RON), разрешение префабов и патчей, **реляционное размещение** (`on: "@floor"`, `align`, `offset`), инстанцирование в Bevy ECS/BSN, привязка GLB/Sculta-ассетов. |
| `gera-mechanics` | Декларативный движок типовых механик: карты ввода (`InputMap`), контроллеры движения, триггеры/действия (`on_collision`, `on_timer`, `on_input`, `on_event`), базовые AABB/сферические коллайдеры, декларативный UI-HUD и аудио-события. |
| `gera-sculta` | Внешний адаптер к бинарнику `sculta` (CLI / MCP), SHA-256 кэш скомпилированных `.glb`, строгий manifold-контроль (`--strict`), проброс отчёта `sculta lint --json`, быстрое превью ассетов. |
| `gera-inspect` | JSON-интроспекция и мутация мира: снимки ECS с короткими алиасами, запросы по семантическим селекторам, delta-first `observe()`, инъекция ввода/событий, транзакционные контрольные точки, JSON-RPC 2.0 сервер (совместимый с BRP + методы `gera.*`). |
| `gera-headless` | Headless-рендеринг без окна и GPU (wgpu + Vulkan Lavapipe): offscreen render targets, одиночные камеры и 4-ракурсный `quad` (front/right/top/iso), детерминированный readback в PNG. |
| `gera-net` | Простой декларативный мультиплеер (см. раздел 7): server-authoritative / host-client поверх `bevy_replicon`, синхронизация помеченных компонентов, RPC-действия, единая логика singleplayer/host/dedicated. |
| `gera-test` | Детерминированный тестовый раннер: прогон ровно `N` фиксированных тиков, ассерты по ECS-запросам, пространственный граф контактов (`INTERSECTING`/`CONTACT`/`NEAR_GAP`/`DISJOINT`), сравнение скриншотов (golden diff), прогон со `Schedule Randomization`. |
| `gera-cli` | Единый CLI `gera` для агентов и человека: `spec`, `validate`, `build`, `run`, `render`, `inspect`, `test`, `net`, `sculta`. |

---

## 4. Декларативный формат сцен и механик (`gera-schema`)

Основной машинный формат — **JSON** (идеален для LLM, строгая валидация по JSON Schema, 100% однозначный парсинг), с опциональной поддержкой **RON** и **TOML** через единый `serde`-слой.

### Пример фрагмента сцены (`scenes/arena.scene.json`)
```json
{
  "$schema": "../schemas/scene.schema.json",
  "id": "arena_01",
  "seed": 42,
  "entities": [
    {
      "name": "floor",
      "tags": ["static", "ground"],
      "mesh": { "primitive": "box", "size": [20, 0.5, 20] },
      "collider": "box",
      "transform": { "pos": [0, -0.25, 0] }
    },
    {
      "name": "player",
      "tags": ["actor", "controllable"],
      "mesh": { "sculta": "assets/models/hero_bot.sculta" },
      "place": { "on": "@floor", "align": { "x": "center", "z": "center" } },
      "collider": "capsule",
      "net": { "sync": ["transform", "health", "score"], "authority": "server" },
      "components": { "health": { "current": 100, "max": 100 }, "speed": 6.0 }
    }
  ],
  "cameras": [
    { "name": "main", "look_at": "@player", "offset": [0, 8, 12], "fov": 50 }
  ]
}
```

### Семантические селекторы (перенесено из Sculta)
Используются одинаково в `gera-scene`, `gera-mechanics`, `gera-inspect` и `gera-test`:
- `@name` — сущность по уникальному имени (`@player`, `@floor`).
- `tag:<t>` — все сущности с тегом (`tag:enemy`, `tag:pickup`).
- `has:<comp>` — сущности с указанным коротким именем компонента (`has:health`).
- `near(<selector>, <radius>)` — пространственный фильтр в радиусе.
- Композиция: `tag:enemy & has:health & near(@player, 10.0)`.

### Декларативные механики (`gera-mechanics`)
Типовые правила описываются таблицей `rules` (триггер → условие → действие):
- **Триггеры:** `on_input("jump")`, `on_collision("tag:actor", "tag:pickup")`, `on_timer(1.5)`, `on_net_action("shoot")`, `on_component_below("@player", "health.current", 1)`.
- **Действия:** `move_relative`, `apply_impulse`, `add_component_value`, `spawn_prefab`, `despawn`, `play_sound`, `emit_event`, `set_ui_text`.
- Для нестандартной логики всегда остаётся escape hatch: подключение Rust-плагина через стабильный `GeraPlugin` в `gera-core`.

---

## 5. JSON-инспекция и управление ECS-миром (`gera-inspect`)

`gera-inspect` предоставляет два режима: **in-process API** (для `gera-test` и headless-прогонов) и **JSON-RPC 2.0 сервер** (совместимый со стандартным Bevy Remote Protocol `world.*` плюс высокоуровневые методы `gera.*`).

| Метод | Назначение |
|---|---|
| `gera.query` | Поиск сущностей по семантическому селектору с фильтром полей (короткие имена: `transform`, `health`, а не `bevy_transform::...`). |
| `gera.observe` | **Delta-first снимок:** возвращает только сущности и компоненты, изменившиеся с указанного `since_tick`. Экономит до 80–90% токенов агента. |
| `gera.mutate` | Типизированная правка компонентов / спаун / деспаун с предварительной валидацией по схеме. |
| `gera.inject_input` | Инъекция действий ввода (`press("jump")`, `axis("move", [1.0, 0.0])`) на указанный тик. |
| `gera.step` | Продвинуть детерминированную симуляцию ровно на `N` тиков (в headless/paused режиме). |
| `gera.snapshot` / `gera.restore` | Транзакционная контрольная точка состояния мира для безопасных экспериментов агента. |
| `gera.lint_spatial` | Расчёт попарного графа контактов (`INTERSECTING`, `CONTACT`, `NEAR_GAP`, `DISJOINT`) для текущей сцены. |

---

## 6. Встроенные headless-скриншоты (`gera-headless`)

- Работает полностью без окна, без `WinitPlugin` и без аппаратного GPU (через `wgpu` + Vulkan **Lavapipe** / Mesa ICD).
- **Режимы съёмки:**
  - `--camera <name>` — рендер с именованной камеры сцены;
  - `--view quad` — автоматический 4-ракурсный студийный контакт-лист (**front / right / top / iso**) вокруг всей сцены или выбранного селектора (`--focus @player`), вдохновлённый Sculta;
  - `--at-ticks 0,60,120` — серия детерминированных кадров за один прогон симуляции.
- Выход: компактный PNG + опциональный JSON-манифест (позиции камер, видимые сущности в frustum, bounding boxes).

---

## 7. Простой декларативный мультиплеер (`gera-net`)

Мультиплеер в Gera проектируется как **минималистичный, предсказуемый и дружелюбный к ИИ-агентам** слой поверх `bevy_replicon` (v0.45+, transport-agnostic, server-authoritative).

### 7.1. Модель и топологии
- **Единая модель авторитета:** **Server-Authoritative** (сервер владеет симуляцией и состоянием, клиенты шлют высокоуровневые намерения/действия `NetAction`, сервер реплицирует изменения).
- **Три режима запуска одного и того же проекта без переписывания логики:**
  1. `singleplayer` — локальный мир без сети (нулевой оверхед);
  2. `host` (listen-server) — один игрок одновременно хостит сервер и играет локально (идеально для инди/кооп-игр);
  3. `server` + `client` — выделенный headless-сервер + клиенты.
- **Транспорт по умолчанию:** лёгкий встроенный UDP/WebSocket-адаптер поверх `bevy_replicon` (переключаемый через конфиг, в т.ч. in-memory loopback-транспорт для детерминированных мультиплеерных автотестов в одном процессе!).

### 7.2. Декларативный API (минимум бойлерплейта)
1. **В JSON-схеме сущности:**
   ```json
   "net": {
     "sync": ["transform", "health", "score"],
     "authority": "server",
     "visibility": "all",
     "rate_hz": 20
   }
   ```
2. **В Rust-коде (при расширении через `GeraPlugin`):**
   - Макрос `#[derive(GeraReplicated)]` автоматически регистрирует компонент в `bevy_replicon` и `gera-inspect`.
   - Клиентские действия объявляются как типизированные команды `NetAction` (например, `MoveInput`, `UseItem`) с автоматической валидацией на сервере.
3. **Запуск и отладка через CLI:**
   - `gera net host --port 7777` / `gera net server --port 7777 --headless` / `gera net client --connect 127.0.0.1:7777`.
   - `gera test --net-clients 2` — поднимает 1 сервер + 2 виртуальных клиента на **in-memory детерминированном транспорте** (с симуляцией задержки/потерь пакетов), прогоняет `N` тиков и проверяет сходимость состояния ECS между сервером и клиентами!

---

## 8. Детерминированное тестирование (`gera-test`)

- **Фиксированный шаг:** `FixedClock { dt_ms: 16 }` (60 Hz) или `dt_ms: 20` (50 Hz), никакой зависимости от wall-clock времени.
- **Сидированный RNG:** единый ресурс `WorldRng(ChaCha8Rng)` с явным `seed` в спецификации сцены/теста.
- **Декларативные тест-сценарии (`tests/*.test.json`):**
  1. Загрузить сцену с `seed`.
  2. Инъектировать последовательность вводов по номерам тиков.
  3. Прогнать `N` тиков.
  4. Проверить ассерты:
     - ECS-запросы (`query("@player").health.current == 80`);
     - Пространственный lint (`no INTERSECTING between @player and tag:wall`, `CONTACT between @player and @floor`);
     - Golden-скриншот (сравнение PNG по порогу SSIM/PSNR);
     - Сетевая консистентность (для мультиплеерных тестов).
- **Проверка скрытых гонок систем:** интеграция `Schedule Randomization` из Bevy 0.20 — прогон одного сценария с разными seed расписания гарантирует отсутствие неявных зависимостей между системами.

---

## 9. Сборка и UX для ИИ-агентов (`gera-cli`)

- **Единая точка входа `gera`:**
  - `gera spec [--topic scene|mechanics|selectors|net|test|sculta] [--json-schema]` — компактная справка под контекст LLM.
  - `gera validate <project>` — мгновенная валидация JSON Schema, ссылок, селекторов и Sculta-скриптов (< 100 мс, без запуска Bevy).
  - `gera run [--headless] [--ticks N] [--observe-diff]` — запуск сцены.
  - `gera render --view quad --out preview.png` — headless-скриншот.
  - `gera test [--net-clients N] [--randomize-schedule]` — автотесты.
- **Пресеты быстрой компиляции (`.cargo/config.toml`):**
  - В dev-профиле: `lld`/`mold` линковщик, `opt-level = 1` для зависимостей (в т.ч. `bevy`), `opt-level = 0` для крейтов `gera-*`, опциональный `dynamic_linking` для мгновенной пересборки.
  - Для 90% итераций ИИ-агента (правка сцен, механик, Sculta-моделей, сетевых параметров) **перекомпиляция Rust вообще не требуется** — используется предсобранный бинарник `gera`.
