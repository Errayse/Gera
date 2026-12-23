# Спецификация 02: Поэтапный план реализации (Roadmap) Gera

Актуализировано: **23 декабря 2026** (после стратегического разворота на собственный AAA-движок с нуля без Bevy).  
Принцип разработки: каждый этап заканчивается **работающим, проверяемым артефактом** с автоматическими тестами и бенчмарками (DoD).

---

## Этапы 1–4. Фундамент AI-native стека *(ЗАВЕРШЕНЫ — 21–22.12.2026)*
- **Этап 1:** Исследование, аудит окружения, первичная архитектура (`research/01–02`, `spec/01–02`).
- **Этап 2:** Cargo workspace, `gera-schema` (JSON Schema Draft 2020-12, валидатор, парсер селекторов), `gera-cli`, эталонные примеры.
- **Этап 3:** `gera-core` (детерминированный рантайм, `FixedClock`, `WorldRng`, `SemanticRegistry`, механики, чекпоинты), `gera-scene` (AABB-размещение, префабы, патчи), `gera run`.
- **Этап 4:** `gera-inspect` (delta-first инспекция, Spatial Contact Graph, JSON-RPC 2.0), `gera-headless` (wgpu 30 + Lavapipe offscreen PNG + quad view), `gera-test` (`.test.json`, schedule randomization, Golden PNG SSIM/PSNR).

---

## Этап 5. Собственное Zero-Bevy ядро `gera-ecs` и миграция workspace *(В РАБОТЕ — 23.12.2026)*

### Задачи
1. Зафиксировать архитектуру собственного AAA-движка с нуля в `research/06-from-scratch-aaa-architecture.md` и обновить `spec/01-architecture.md`, `spec/02-roadmap.md`.
2. Реализовать крейт `crates/gera-ecs` (**0 внешних зависимостей**):
   - Generational `Entity` (`index: u32`, `generation: u32`) и `EntityAllocator` с free-list.
   - Contiguous SoA `SparseSet<T>` с `O(1)` insert / swap-remove и прямым доступом к плотным срезам.
   - `World` (сущности, компоненты, типобезопасные ресурсы, быстрые мульти-компонентные итераторы).
   - Детерминированный DAG `Schedule` с топологической сортировкой, обнаружением циклов и встроенным `shuffle_seed: Option<u64>`.
3. Полностью перевести `gera-core` на `gera-ecs` и удалить `bevy_adapter.rs`.
4. Заменить `bevy_math` в `gera-headless` на прямой `glam`, удалить все `bevy_*` зависимости из корневого `Cargo.toml` и `Cargo.lock`.
5. Провести бенчмарки **До (Bevy 0.20.1) vs После (Gera Native SoA ECS)**: количество крейтов, размер бинарника, скорость тика на 100 000 сущностей, прогнать `cargo test --workspace` и `cargo clippy`.

### Критерии готовности (DoD)
- **0 крейтов `bevy*`** в `Cargo.toml` и `Cargo.lock`.
- Все существующие и новые тесты (`gera-ecs`, `gera-core`, `gera-scene`, `gera-inspect`, `gera-headless`, `gera-test`, `gera-cli`) проходят без ошибок, `cargo clippy --workspace --all-targets` чист.
- Бенчмарк 100 000 сущностей подтверждает высокую пропускную способность SoA-ядра.

---

## Этап 6. GPU-Driven AAA рендер (`gera-render`)

### Задачи
1. Исследование и спецификация GPU-driven пайплайна (bindless, meshlets, Hi-Z culling, Visibility Buffer, Radiance Cascades GI).
2. PBR-материалы (metallic-roughness, normal maps), каскадные тени (CSM), инстансинг и GPU frustum/Hi-Z culling.
3. Поддержка meshlet-кластеров (64v/126t) и единого рендер-графа с сохранением 100% детерминированного headless-режима для `gera render` и Golden PNG тестов.

### Критерии готовности (DoD)
- Сцена с 10 000+ инстансов рендерится GPU-driven indirect путём с тенями и PBR; headless-рендер и Golden PNG тесты зелёные.

---

## Этап 7. Детерминированная SoA-физика (`gera-physics`) и стриминг мира (`gera-stream`)

### Задачи
1. Собственный детерминированный SoA XPBD-решатель (твёрдые тела, коллизии AABB/Sphere/Capsule/OBB, трение, реституция) + BVH/Spatial-Hash broadphase.
2. Интеграция контактов физики в триггеры `OnContact` / `OnNear` и `Spatial Contact Graph`.
3. Параллельный детерминированный исполнитель DAG-расписания и чанковый стриминг мира (`gera-stream`).

### Критерии готовности (DoD)
- Побитово детерминированная симуляция 1 000+ физических тел на 60 Гц; `OnContact` и `OnNear` работают в `gera test`.

---

## Этап 8. Интеграция Sculta (`gera-sculta`) и процедурное аудио (`gera-audio`)

### Задачи
1. Внешний CLI/MCP-мост к Sculta (без GPL-линковки) с SHA-256 кэшем `.glb` и загрузкой glTF/GLB-мешей в рендер.
2. Базовый аудио-движок (`gera-audio`) с декларативными SFX/шинами и headless-режимом без аудиоустройства.

### Критерии готовности (DoD)
- Декларативная 3D-сцена со Sculta-моделью рендерится в `gera render --view quad` и проходит `gera test`.

---

## Этап 9. Детерминированный мультиплеер (`gera-net`) и AI-Native MCP (`gera-mcp`)

### Задачи
1. Собственный лёгкий транспорт и детерминированная state-sync / rollback-синхронизация (1 сервер + N клиентов + in-memory транспорт для автотестов с эмуляцией latency/loss).
2. Тонкий MCP-сервер `gera-mcp` (fused 1-turn `step + observe + render`) и 2 эталонных мини-проекта-бенчмарка для ИИ-агентов.

### Критерии готовности (DoD)
- `gera test --net-clients 2` подтверждает синхронизацию состояния в заданном бюджете тиков; ИИ-агент собирает и тестирует игру целиком через `gera`.
