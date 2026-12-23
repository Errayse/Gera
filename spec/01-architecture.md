# Спецификация 01: Архитектура игрового движка Gera

Версия спецификации: **0.2 (Zero-Bevy From-Scratch AAA Architecture)** · Дата: **23 декабря 2026**.  
Язык ядра: **Pure Rust (Edition 2024, MSRV 1.97.1)** · Внешних зависимостей от Bevy: **0**.

---

## 1. Архитектурные принципы

1. **Собственное сверхлёгкое ядро с нуля (Zero-Bevy, DOD-First):** никакой зависимости от Bevy или сторонних монолитных движков. Максимальная производительность достигается за счёт Data-Oriented Design (плотные SoA-массивы `SparseSet<T>` / чанки, cache-friendly итерация, zero-alloc горячий тик, SIMD-математика `glam`) и поэтапного перехода к GPU-driven рендеру.
2. **Декларативность по умолчанию (Data-First):** 80–90% типовой игры (сцены, расстановка объектов, 3D-модели Sculta, коллизии, механики, UI, аудио, сетевые поля) описывается декларативно в JSON/RON, валидируется по JSON Schema за миллисекунды и запускается **без перекомпиляции Rust**.
3. **Семантическая адресация вместо сырых индексов:** сущности адресуются по стабильным именам, тегам и пространственным предикатам (`@player`, `tag:enemy`, `near(@player, 5.0)`).
4. **Детерминизм и проверяемость из коробки:** фиксированный шаг симуляции (`FixedClock`), сидированный RNG (`WorldRng`), DAG-планировщик с `--randomize-schedule`, встроенные headless-скриншоты, JSON-инспекция ECS и Spatial Contact Graph.
5. **Токен-экономия и полная понятность для ИИ-агентов:** компактные JSON-ответы, delta-first diff, «0 токенов при чистой проверке», прогрессивная справка `gera spec --topic <domain>`.

---

## 2. Слоистая структура

```text
┌─────────────────────────────────────────────────────────────────────────┐
│  Слой 4: Интерфейс для ИИ-агентов и разработчиков                       │
│  gera-cli (CLI + JSON output) · JSON Schemas · gera-mcp (Этап 9)        │
├─────────────────────────────────────────────────────────────────────────┤
│  Слой 3: Игровые, верификационные и AAA-подсистемы                      │
│  gera-scene │ gera-inspect │ gera-headless / gera-render (GPU-driven)   │
│  gera-test  │ gera-physics (XPBD) │ gera-stream │ gera-sculta │ gera-net│
├─────────────────────────────────────────────────────────────────────────┤
│  Слой 2: Детерминированный рантайм-фасад (gera-core)                    │
│  GeraApp · FixedClock · WorldRng · SemanticRegistry · Mechanics · IO    │
├─────────────────────────────────────────────────────────────────────────┤
│  Слой 1: Собственное DOD-ядро ECS (gera-ecs, 0 внешних зависимостей)    │
│  Generational Entity · Contiguous SoA SparseSet<T> · Resources · DAG    │
└─────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Граф крейтов (`crates/gera-*`)

```text
                    gera-schema  (pure Rust, JSON Schema, валидация)
                     ▲       ▲
        ┌────────────┘       └──────────────────┐
        │                                       │
    gera-ecs (0 external deps!)                 │
        ▲                                       │
        └──────────► gera-core ◄────────────────┘
                     ▲   ▲   ▲
        ┌────────────┘   │   └──────────────┐
        │                │                  │
    gera-scene      gera-inspect      gera-headless (glam + wgpu 30)
        ▲                ▲                  ▲
        └────────┬───────┴────────┬─────────┘
                 │                │
             gera-test            │
                 ▲                │
                 └─── gera-cli ───┘
```

### Текущие крейты (реализованы)
| Крейт | Ответственность |
|---|---|
| `gera-ecs` | Собственное сверхлёгкое SoA ECS-ядро (**0 внешних зависимостей**): generational `Entity`, плотные `SparseSet<T>`, `World`, типобезопасные ресурсы, детерминированный DAG `Schedule` с `shuffle_seed`. |
| `gera-schema` | Все декларативные структуры (`ProjectSpec`, `SceneSpec`, `EntitySpec`, `MechanicSpec`, `TestSpec`), парсер селекторов, экспорт Draft 2020-12 JSON Schema, статический валидатор. |
| `gera-core` | Детерминированный рантайм `GeraApp` поверх `gera-ecs`: `FixedClock`, `WorldRng`, `SemanticRegistry`, движок декларативных механик, ввод, транзакционные чекпоинты (`WorldCheckpoint`). |
| `gera-scene` | Загрузчик `SceneSpec`, реляционное AABB-размещение (`on_top_of`, `next_to`, `inside`), префабы и патчи. |
| `gera-inspect` | Delta-first инспекция ECS (`GeraInspector`), Spatial Contact Graph (`on_top_of`, `penetrates`, `floating`, `out_of_bounds`), JSON-RPC 2.0 сервер (`gera.*` + BRP-совместимые алиасы). |
| `gera-headless` | Автономный offscreen-рендерер (`glam` + `wgpu 30` + WGSL + Lavapipe fallback): single-view и 4-view quad PNG + JSON-манифест. |
| `gera-test` | Декларативный раннер `.test.json`, `--randomize-schedule`, проверки Spatial Contact Graph, pure-Rust Golden PNG diff (MAE/RMSE/PSNR/SSIM). |
| `gera-cli` | Единый CLI `gera`: `spec`, `validate`, `run`, `inspect`, `render`, `test`, `schema-export`. |

### Планируемые AAA-крейты (Этапы 6–9)
- `gera-render` — GPU-driven Vulkan/wgpu рендер (bindless, meshlets, Hi-Z culling, PBR + тени, Radiance Cascades GI).
- `gera-physics` — детерминированный SoA XPBD-решатель и BVH/Spatial-Hash broadphase.
- `gera-stream` — чанковый стриминг открытого мира с LOD-приоритетами.
- `gera-sculta` — внешний CLI/MCP-мост к Sculta с SHA-256 кэшем `.glb` (без GPL-линковки).
- `gera-audio` — процедурный и пространственный аудио-конвейер.
- `gera-net` — детерминированный rollback / state-sync мультиплеер.
- `gera-mcp` — тонкий MCP-сервер для ИИ-агентов (fused 1-turn `step + observe + render`).

---

## 4. Инварианты и политика качества

- `unsafe_code = "forbid"` на уровне workspace; `unwrap_used = "deny"`, `panic_in_result_fn = "deny"`.
- Ни одной зависимости `bevy_*` в `Cargo.toml` и `Cargo.lock`.
- Детерминизм: одинаковый `seed` + одинаковые входные события гарантируют побитово идентичные `WorldSnapshot` и `EmittedEvent`.
- Каждая подсистема обязана иметь автоматические юнит- и интеграционные тесты + измеримые бенчмарки производительности.
