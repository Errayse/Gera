# Этап 11. Исследование: SoA-скелетная анимация (`gera-anim`) и AI-native UI (`gera-ui`)

Дата: 28.12.2026
Статус: зафиксированы архитектурные решения для реализации в Gera (0 зависимостей Bevy, `unsafe_code = "forbid"`).

---

## 1. Скелетная анимация: SoA, сжатие, скиннинг и детерминизм

### 1.1. Сравнение подходов

| Подход / библиотека | Ключевая идея | Производительность на Rust | Понятность для ИИ-агентов | Решение для Gera |
|---|---|---|---|---|
| **ozz-animation** (Guillaume Blanc) | Runtime-структуры в формате **SoA** (группы по 4 кости, топологическая сортировка родителей перед детьми), offline keyframe reduction, кэш курсора сэмплирования | Отличная локальность кэша L1/L2, линейный проход по массиву родителей без рекурсии и указателей | Предсказуемый плоский граф костей, простая сериализация в JSON и POD | **Берём за основу**: SoA-скелет с топологическим порядком `parents[i] < i`, разделение `Spec` (JSON) и runtime-POD (`.gpk`) |
| **ACL — Animation Compression Library** (Nicholas Frechette) | Квантование кватернионов **Smallest-Three** (отбрасывание наибольшей компоненты, восстановление через `sqrt(1 - sum_sq)`), range-квантование T/S, сегментирование для быстрого seek | ~50% экономии памяти для вращений (8 байт против 16 байт `[f32; 4]`) с угловой ошибкой `< 5e-5` рад; дешёвая распаковка на CPU | Детерминированный целочисленный формат, легко валидировать и проверять побитово | **Берём за основу**: `PackedQuat` (Smallest-Three, 3×`i16` + `u16` индекс = 8 байт, `Pod`) + `PackedVec3` (range-квантование `[u16; 3]` = 8 байт) |
| **Linear Blend Skinning (LBS)** | Матричная палитра `M_i = World_i * InvBind_i`, линейная комбинация 4 матриц на вершину | Максимальная скорость на CPU и в WGSL compute; корректно поддерживает неравномерный scale | Классический формат glTF 2.0, простой для отладки и инспекции матриц | **Основной путь** (CPU-эталон + WGSL compute `@workgroup_size(64)`) |
| **Dual Quaternion Skinning (DQS)** (Kavan et al., 2007) | Смешивание дуальных кватернионов (жёсткие преобразования без артефакта «фантика» / candy-wrapper) | ~1.3–1.6× дороже LBS, требует отдельного шага для scale | Полезен как опциональный режим для органических персонажей | **Реализуем опционально** на CPU (`DualQuat` + `skin_vertices_dqs_cpu`) для сравнения и тестов |
| **GPU Skinning через Compute (WGSL)** | Предварительный `@compute`-проход деформирует вершинный буфер до рендера (совместим с meshlets и CSM-тенями без дублирования скиннинга в shadow/pbr-проходах) | Один проход на кадр на все проходы рендера; нативная интеграция с `wgpu 30` и `gera-render` | Выходной буфер можно считать обратно и побитово/допуском сравнить с CPU-эталоном | **Реализуем** `shaders/skinning.wgsl` + `GpuSkinner` поверх `wgpu 30` с автоматической проверкой против CPU-эталона |

### 1.2. Детерминированное сэмплирование по фиксированному тику

Для побитового детерминизма (сетевой rollback в `gera-net`, golden-тесты в `gera-test`) время анимации никогда не берётся из wall-clock `Instant`. Вместо этого сэмплирование параметризуется дискретным тиком симуляции:
- `tick: u64`, `sim_hz: u16` (по умолчанию 60 Гц),
- клип хранит `duration_ticks: u64` и `sample_rate_hz: u16`,
- перевод тика симуляции в фазу клипа выполняется через целочисленное приведение по модулю `duration_ticks` (при `looping = true`) либо насыщающий `min(duration_ticks)`, с детерминированной интерполяцией `lerp` (T/S) и shortest-path `nlerp` (R).
- Хеш позы (`pose_hash`) и палитры (`palette_hash`) вычисляется по каноническим IEEE-754 битам (с нормализацией `-0.0 -> +0.0`).

### 1.3. Запекание в `.gpk` без поломки совместимости v1

Существующий контейнер `.gpk` v1 (`GPK_MAGIC = "GPK1"`, `GPK_VERSION = 1`, 80-байтный `GpkHeader`, 144-байтный `GpkTocEntry`) расширяется **обратно совместимо**:
- В `AssetKind` добавляются новые дискриминанты: `Skeleton = 6` и `AnimClip = 7`.
- Скелеты и клипы сохраняются как 64-байтно выровненные POD-секции (`GSK1` и `GAC1`) в основном payload через существующие поля `data_offset` / `data_len` записи TOC.
- Старые архивы `.gpk` v1 читаются без изменений; целостность защищена общим `content_sha256`.

---

## 2. AI-native UI: Retained vs Immediate, Layout и инспекция

### 2.1. Сравнение подходов

| Библиотека / модель | Архитектура | Зависимости и вес в Rust | Понятность для ИИ-агентов | Решение для Gera |
|---|---|---|---|---|
| **Taffy** (DioxusLabs) | Retained Flexbox + CSS Grid layout на Rust | Лёгкий pure-Rust крейт, но тянет ~10–15 транзитивных крейтов (`slotmap`, `grid`, и т.д.) и сложную CSS-модель | Хорош для точного CSS, но для HUD/игровых меню избыточен | **Вдохновение для Flex-модели**, но без добавления внешних зависимостей |
| **Clay** (Nic Barker) | Однопроходный/двухпроходный arena-layout (Flexbox-подмножество), плоский список draw-команд, 0 зависимостей | C99-библиотека (для Rust нужен FFI/bindgen → нарушает `unsafe_code = "forbid"`) | Микросекундный layout и простой плоский список квадов — идеально для рендера | **Берём архитектуру**: плоская арена узлов, 2-проходный Flex-layout (intrinsic sizing → placement), плоский список `UiQuad` на чистом safe Rust |
| **egui** | Immediate-mode UI | Большое дерево зависимостей, состояние пересоздаётся каждый кадр | Слабая декларативность: ИИ-агенту сложно инспектировать и диффать дерево без отдельной обёртки | **Не подходит** как основной игровой UI для ИИ-агентов |
| **Xilem / Masonry** | Retained-дерево виджетов с типобезопасной реактивностью | Крупный стек (Vello/Parley/AccessKit), долгое время сборки | Отличная модель retained-дерева, но избыточна для встроенного движка | **Берём идею retained-дерева** с dirty-флагом и минимальными мутациями |
| **AccessKit** | Семантическое дерево доступности (Role, Name/Text, Bounds, States, Actions) | Стандарт де-факто для UI-автоматизации и скринридеров | **Идеальная модель для ИИ-агентов**: агент видит роли, id, текст, экранные прямоугольники и интерактивность в JSON | **Берём семантику** для `UiSnapshot` (роли `Panel`, `Text`, `Button`, `ProgressBar`, `Badge`, экранные `Rect`, `hit_test`, `layout_hash`) |

### 2.2. Архитектурное решение для `gera-ui`

1. **0 новых внешних зависимостей** (используются только workspace-крейты: `bytemuck`, `gera-math`, `png`, `schemars`, `serde`, `serde_json`, `thiserror`), `unsafe_code = "forbid"`.
2. **Декларативный JSON/RON формат** (`UiTreeSpec`) с автоматической Draft 2020-12 JSON Schema через `schemars`.
3. **Детерминированный 2-проходный Flex-layout** (Row/Column, `Auto` / `Px` / `Percent` / `Grow`, `padding`, `gap`, `min`/`max`, `align_items`, `justify_content`, измерение текста).
4. **Retained-дерево** (`UiTree`) с плоским массивом узлов, индексацией по `id`, точечными мутациями (`set_text`, `set_progress`, `set_visible`), `hit_test(x, y)` и JSON-снапшотом `UiSnapshot` с детерминированным `layout_hash`.
5. **Рендеринг**: генерация плоского POD-массива `UiQuad` (64 байта, готов для instanced GPU-рендера в `gera-render`) + детерминированный headless software-растеризатор в RGBA/PNG со встроенным 5×7 растровым шрифтом для визуальной проверки ИИ-агентом.

---

## 3. Проверенные источники

1. ozz-animation — Features & SoA runtime architecture: https://guillaumeblanc.github.io/ozz-animation/documentation/features/
2. ozz-animation — Keyframe reduction & runtime quantization: https://guillaumeblanc.github.io/ozz-animation/samples/optimize
3. Animation Compression Library (ACL) 2.2 — Rotation and vector formats: https://nfrechette.github.io/acl/2.2/rotation_and_vector_formats/
4. Ladislav Kavan et al. (2007) — Skinning with Dual Quaternions: https://scispace.com/papers/skinning-with-dual-quaternions-2xo6e4xd26
5. Dual-Quaternion Skinning explained: https://vidar.games/posts/dual-quaternion-skinning/
6. GPU Skinning comparison (LBS/DQS, Vertex/Compute/Mesh Shader): https://www.shader.jp/blog/graphics-samples-gpu-skinning/
7. Taffy — Rust Flexbox & CSS Grid layout library: https://github.com/DioxusLabs/taffy
8. Clay — High performance arena-allocated UI layout library: https://github.com/nicbarker/clay
9. Xilem Masonry (retained Rust UI): https://crates.io/crates/xilem_masonry
10. AccessKit — Accessibility tree infrastructure for UI toolkits: https://github.com/AccessKit/accesskit
11. 2025 Survey of Rust GUI Libraries: https://www.boringcactus.com/2025/04/13/2025-survey-of-rust-gui-libraries.html
