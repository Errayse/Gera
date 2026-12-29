# Исследование 11 (Этап 9): Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`)

Дата: **25 декабря 2026**  
Статус: **Принято к реализации (Этап 9 дорожной карты Gera)**  
Контекст: Завершены Этапы 1–8 (собственное Zero-Bevy ядро `gera-math`/`gera-jobs`/`gera-ecs`, GPU-driven PBR+CSM рендер `gera-render`, детерминированная SoA XPBD-физика `gera-physics`, стриминг `gera-stream`, процедурный 3D-ассет пайплайн `gera-sculta`, headless DSP-аудио `gera-audio`).

---

## 1. Аудит существующей кодовой базы (Этапы 1–8)

| Крейт | Готовая опора для Этапа 9 | Что требуется добавить |
|---|---|---|
| `gera-core` | `GeraApp` с детерминированным `FixedClock`, `WorldRng` (`ChaCha8Rng`), `InputEvent { tick, action, pressed, axis, client_id }`, `save_checkpoint()` / `restore_checkpoint()`, `snapshot() -> WorldSnapshot`, `contacts()`, `audio_inspection()`. | Поверх `GeraApp` строится авторитативный `NetServer` и предсказывающий `NetClient` с кольцевым буфером чекпоинтов. |
| `gera-schema` | `EntitySpec.net` (`sync`, `authority`, `interpolation`, `tick_rate_hz`) и `InputSpec.client_id` уже присутствуют в схеме. | Изменений в схеме не требуется — полная обратная совместимость. |
| `gera-inspect` | `GeraInspector` с delta-инспекцией, Spatial Contact Graph и JSON-RPC 2.0 helper. | Переиспользуется внутри `gera-mcp` для детальной инспекции и компактных диффов ECS. |
| `gera-headless` | Offscreen PBR+CSM рендер через `wgpu 30` / Lavapipe с побитовым детерминизмом. | Подключается в fused-инструмент `gera_step_observe_render` в `gera-mcp`. |
| `gera-test` | `run_test_spec` / `run_test_file` с поддержкой schedule randomization и JSON-отчёта. | Расширение `TestRunOptions` флагами `--net-clients`, `--net-latency-ticks`, `--net-loss-pct`, `--net-budget-ticks` и полем `net_report`. |
| `gera-cli` | Подкоманды `spec`, `validate`, `run`, `inspect`, `render`, `audio`, `test`, `bench`. | Добавление `gera mcp`, сетевых флагов в `gera test` и сетевых метрик в `gera bench`. |

---

## 2. Детерминированный мультиплеер на Rust (тренды 2025–2026)

### 2.1. Выбор модели синхронизации
В экосистеме Rust 2025–2026 доминируют два подхода:
1. **Pure Rollback / Lockstep (GGRS, Nethercore)**: минимальный трафик (передаются только вводы), но плохо масштабируется на десятки/сотни сущностей с частичной видимостью (interest management) и требует строгой синхронизации всех пиров.
2. **Server-Authoritative State-Sync + Client-Side Prediction + Rollback/Reconciliation (Lightyear, Overwatch/Source2-style)**:
   - Сервер держит каноническую симуляцию `GeraApp` и рассылает компактные дельта-снапшоты.
   - Клиент локально предсказывает собственные вводы, хранит кольцевой буфер `(tick, WorldCheckpoint, inputs)` и при получении авторитативного снапшота проверяет расхождение (`reconcile_threshold`).
   - При расхождении выполняется **rollback** к авторитативному состоянию и **re-simulation** буферизованных вводов до текущего клиентского тика.
   - Удалённые сущности сглаживаются через **snapshot interpolation** между двумя последними подтверждёнными снимками.

**Решение для `gera-net`:** выбираем гибрид **Server-Authoritative State-Sync + Client-Side Prediction + Rollback/Reconciliation + Snapshot Interpolation**. Это естественно ложится на `GeraApp::save_checkpoint()` / `restore_checkpoint()`, поддерживает chunk-based interest management и даёт побитово верифицируемую сходимость (`state_hash`).

### 2.2. Битовая упаковка и дельта-компрессия относительно acked baseline
- Собственный безопасный (`unsafe_code = "forbid"`) побитовый сериализатор `BitWriter` / `BitReader`.
- Заголовок пакета (`PacketHeader`): `tick: u32`, `seq: u16`, `ack: u16`, `ack_bits: u32` (96 бит = 12 байт).
- Квантование координат (`[-512.0, 512.0]` в 20 бит → точность ~0.001 м) и скоростей (`[-128.0, 128.0]` в 14 бит → точность ~0.015 м/с), углов поворота (12 бит на ось).
- **Per-client acked baseline**: сервер хранит историю отправленных снимков по тикам и кодирует дельту **относительно последнего тика, реально подтверждённого конкретным клиентом** (`baseline_tick`). Неизменившиеся сущности (изменение меньше порога квантования) не передаются вовсе; передаётся битовая маска изменений полей (`pos`, `rot`, `vel`). Это исключает рассинхронизацию при потере пакетов и обеспечивает кратное сжатие трафика (`delta_compression_ratio > 2×–10×` на статичных/полустатичных сценах).

### 2.3. Chunk-Based Interest Management
- Пространство разбивается на чанки размера `chunk_size` (по умолчанию 16 м) по координатам `(cx, cz)` (в стиле `gera-stream`).
- Для каждого клиента передаются сущности в пределах `view_radius_chunks` (по метрике Чебышёва) вокруг его фокусной позиции, плюс глобальные статические сущности (опционально).

### 2.4. Транспортный слой без тяжёлого async-рантайма
- Трейт `NetTransport` абстрагирует передачу датаграмм.
- **`SimulatedNetwork` / `InMemoryTransport`**: детерминированный симулятор сети на `rand_chacha::ChaCha8Rng` с параметрами `latency_ticks`, `jitter_ticks`, `packet_loss_pct`, `duplicate_pct`, `reorder_pct`. Гарантирует 100% воспроизводимость сетевых тестов в CI.
- **`UdpTransport`**: тонкая неблокирующая обёртка над `std::net::UdpSocket` (loopback / LAN) с нулевыми дополнительными зависимостями (без `tokio`).

### 2.5. Верификация детерминизма
- Единая функция `world_state_hash(&WorldSnapshot) -> u64` (FNV-1a 64-bit) хеширует отсортированный по `EntityId` список сущностей (позиция, поворот, масштаб, скорость с квантованием/нормализацией `-0.0` → `0.0`).
- Высокоуровневый прогон `run_net_simulation` возвращает `NetSimReport` (JSON): `converged`, `ticks_to_converge`, `rollback_count`, `max_position_error`, `server_hash`, `client_hashes`, `packets_sent`, `packets_dropped`, `bytes_sent`, `delta_compression_ratio`.

---

## 3. AI-Native MCP-сервер для игрового движка (`gera-mcp`)

### 3.1. Соответствие спецификации MCP `2025-06-18` / `2025-11-25`
- Транспорт: **newline-delimited JSON-RPC 2.0 over stdio** (чтение по строкам из `stdin`, запись компактных JSON-строк в `stdout`, логи только в `stderr`).
- Поддерживаемые методы:
  - `initialize` (возвращает `protocolVersion: "2025-11-25"` или согласованную версию клиента, `capabilities: { tools: {}, resources: {} }`, `serverInfo`)
  - `notifications/initialized` (нотификация без ответа)
  - `ping`
  - `tools/list` (автогенерируемые JSON Schema через `schemars 1.2`)
  - `tools/call` (структурированный текстовый/JSON контент + `isError` при доменных ошибках)
  - `resources/list` и `resources/read` (`gera://sessions`, `gera://session/{id}/snapshot`)
- Корректные коды ошибок JSON-RPC 2.0: `-32700` (Parse error), `-32600` (Invalid Request), `-32601` (Method not found), `-32602` (Invalid params), `-32603` (Internal error).

### 3.2. Fused 1-Turn Примитив `gera_step_observe_render`
Классические MCP-обёртки вокруг игровых движков требуют от ИИ-агента 4–5 последовательных ходов на одну итерацию проверки: `inject_input` → `step` → `inspect` → `render` → `read_image`.  
В `gera-mcp` ключевая операция объединена в один атомарный инструмент **`gera_step_observe_render`**:
1. Принимает опциональный массив вводов `inputs` и число тиков `ticks`.
2. Продвигает сессию `GeraApp` на `ticks` тиков.
3. Вычисляет компактный ECS-дифф относительно предыдущего наблюдения сессии (только изменившиеся сущности) либо полный снимок.
4. Собирает контакты физики (`gera-physics`), телеметрию аудио (`gera-audio`) и `state_hash`.
5. При `render: true` выполняет детерминированный headless PNG-рендер (`gera-headless`), сохраняет файл (или временный путь) и возвращает `path`, `width`, `height`, `checksum_fnv1a` и опционально `base64`.

### 3.3. Набор из 7 инструментов MCP
1. `gera_validate` — статическая валидация JSON-сцены/теста/проекта.
2. `gera_load_scene` — загрузка сцены (путь или inline JSON) в именованную сессию `session_id`.
3. `gera_step_observe_render` — fused 1-turn шаг + дифф/снимок + физика/аудио + опциональный PNG-рендер.
4. `gera_inspect` — детальная инспекция сущностей по селектору, контактов, аудио и Spatial Contact Graph.
5. `gera_test` — запуск `.test.json` (в том числе с `net_clients`).
6. `gera_net_sim` — запуск детерминированной мультиплеер-симуляции (1 сервер + N клиентов, latency/jitter/loss/budget).
7. `gera_bench` — запуск встроенного бенчмарка ECS + дельта-снапшотов/rollback с возвратом JSON-метрик.

---

## 4. Архитектурные инварианты и критерии готовности (DoD)

- **Zero Bevy**, **`unsafe_code = "forbid"`**, **0 предупреждений `clippy --workspace --all-targets -- -D warnings`**, без `unwrap()` / `expect()` в production-коде.
- `gera-net`: 100% детерминизм между запусками, сходимость при latency + jitter + 10% packet loss в пределах бюджета тиков, рабочий rollback/reconciliation, interest management и реальный UDP loopback.
- `gera-mcp`: сквозной JSON-RPC stdio-протокол со всеми 7 инструментами и корректной обработкой ошибок.
- 2 эталонных мини-проекта-бенчмарка для ИИ-агентов: `examples/bench_coop_arena/` (мультиплеер + контакты + аудио, `--net-clients 2`) и `examples/bench_physics_tower/` (физика + headless render + MCP workflow).
