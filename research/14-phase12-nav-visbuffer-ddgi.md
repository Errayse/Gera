# Исследование 14: Навигация (`gera-nav`), Visibility Buffer и DDGI (Этап 12)

Дата: **28 декабря 2026**  
Контекст: Этап 12 дорожной карты (`spec/02-roadmap.md`) — детерминированная навигация из геометрии `.gpk` (`gera-nav`) и отложенное текстурирование по Visibility Buffer + динамические зонды глобального освещения DDGI поверх GPU-driven пайплайна `gera-render` (`wgpu 30`, Vulkan / Lavapipe).

Критерии оценки вариантов:
1. **Понятность для ИИ-агентов**: декларативный JSON/JSON Schema (`schemars`), прозрачная инспекция, побитовый детерминизм (`navmesh_hash`, `path_hash`, `ddgi_hash`, SHA-256 PNG), отсутствие «чёрных ящиков».
2. **Производительность на Rust**: минимум внешних зависимостей (цель — **0 новых крейтов**), 100% safe Rust (`unsafe_code = "forbid"`), SoA-структуры данных, кеш-дружелюбные проходы.

---

## 1. Навигация (`gera-nav`): генерация навмеша, поиск пути и локальное избегание

### 1.1 Построение навигационного представления

| Подход | Суть и источники | Понятность для ИИ-агентов | Производительность на Rust | Решение |
|---|---|---|---|---|
| **Recast/Detour (voxel → region → contour → poly)** | Вокселизация в heightfield, эрозия по радиусу, watershed-регионы, трассировка контуров, полигональная сетка. Примеры на Rust: [recast-rs](https://github.com/wowemulation-dev/recast-rs), [waymark](https://lib.rs/crates/waymark), [landmark](https://crates.io/crates/landmark), [repame-nav](https://lib.rs/crates/repame-nav). | Средняя: полигональные графы сложнее валидировать, контурные артефакты чувствительны к порядку обхода. | Высокая для огромных открытых миров, но большой объём кода (~5–10k SLoC) и риск FFI/unsafe при обёртках вроде `divert`. | Берём **воксельный/heightfield-пайплайн** (slope, clearance, radius erosion, step_height, регионы), но храним компактную плотную сетку проходимых ячеек. |
| **Heightfield NavGrid + связные регионы + Funnel/String-Pulling** | Растеризация треугольников `.gpk` в 2D/2.5D heightfield-сетку (`cell_size`, `max_slope_deg`, `height`, `radius`, `step_height`), BFS-разметка связных регионов, детерминированный A* + сглаживание пути (supercover LOS / string-pulling). | **Максимальная**: регулярная сетка с явными координатами, JSON-отчётом, `navmesh_hash`, простым бинарным POD-форматом `GNV1` в `.gpk`. | **Очень высокая**: O(1) индексация в плоском массиве, 0 `unsafe`, 0 внешних зависимостей, компиляция и A* за микросекунды–миллисекунды. | **Выбран как основной фундамент `gera-nav`**. |
| **Flow Fields (векторные поля)** | Интеграционное поле от цели (Dijkstra/BFS) + градиентное поле направлений для сотен/тысяч агентов к одной цели. | Высокая (поле направлений легко инспектировать), но плохо подходит для разнонаправленных индивидуальных маршрутов. | Отлично для орд к общей цели, избыточно при уникальных целях на агента. | Отложено на будущее расширение поверх той же `NavMesh`-сетки. |

### 1.2 Поиск пути и сглаживание

- **Детерминированный A***: 8-связная сетка с запретом срезания углов через непроходимые диагональные соседи и проверкой перепада высот `|h_a - h_b| <= step_height`.
- **Побитовый tie-break**: в `BinaryHeap` ключ сравнения — канонический кортеж `(f_bits: u32, h_bits: u32, cell_idx: u32)` (где `f32::to_bits()` для неотрицательных конечных величин монотонен). Это полностью исключает недетерминизм порядка извлечения равных узлов.
- **String-pulling / Funnel**: проход видимости (supercover DDA/Bresenham) по проходимой сетке с контролем `step_height` убирает «лесенку» 8-связной сетки и выдаёт минимальный список 3D-точек маршрута.
- **Хэширование**: `navmesh_hash` (FNV-1a 64 по заголовку и битам высот/флагов) и `path_hash` (FNV-1a 64 по битам координат всех путевых точек).

### 1.3 Локальное избегание

| Подход | Источники | Понятность для ИИ | Производительность на Rust | Решение |
|---|---|---|---|---|
| **ORCA / RVO2** | Reciprocal Velocity Obstacles с линейным программированием полуплоскостей; анализ детерминизма ([StackExchange: deterministic RVO2/ORCA](https://gamedev.stackexchange.com/questions/216986/deterministic-rvo2-orca-is-it-possible)), Rust-реализации [dodgy_2d](https://lib.rs/crates/dodgy_2d), [waymark-crowd](https://lib.rs/crates/waymark-crowd), [flow-aware RVO (2026)](https://link.springer.com/article/10.1007/s00371-026-04708-3). | **Высокая**: геометрически прозрачные полуплоскости скоростей, фиксированный тик, синхронный Jacobi-апдейт (независимость от порядка мутаций). | **Высокая**: SoA-массивы (`pos_x`, `pos_z`, `vel_x`, `vel_z`, `radius`), 1D+2D LP-решатель ~100 строк safe Rust, 0 аллокаций на горячем пути при переиспользовании буфера ограничений. | **Выбран для `CrowdSim`** в `gera-nav`. |
| **Простые силы отталкивания (Boids / Steering)** | Потенциальные поля отталкивания. | Высокая, но склонны к осцилляциям и залипаниям в узких проходах. | Максимальная, но ниже качество расхождения. | Отклонён в пользу ORCA. |

---

## 2. Visibility Buffer поверх GPU-driven пайплайна (`gera-render`)

| Подход | Суть и источники | Понятность для ИИ | Производительность и ограничения `wgpu 30` / Lavapipe | Решение |
|---|---|---|---|---|
| **Nanite-style 64-bit atomic software rasterizer** | Упаковка `(depth << 32) | vis_id` в `R64Uint` через `atomicMax`. Источники: [nanite-webgpu](https://github.com/Scthe/nanite-webgpu), [Nanite GPU Driven Materials](https://www.sctheblog.com/blog/nanite-materials-notes/), [Virtual Geometry in Bevy 0.15](https://jms55.github.io/posts/2024-11-14-virtual-geometry-bevy-0-15/). | Средняя: сложный compute-растеризатор и кластерный DAG. | В `wgpu 30` / WebGPU / Lavapipe 64-битные атомики на текстурах не являются переносимым стандартом. | Не используем 64-bit атомики; оставляем на этап виртуальной геометрии. |
| **Hardware Rasterization → `R32Uint` Visibility Buffer + Programmable Vertex Pulling (PVP)** | Классический Visibility Buffer (Burns & Hunt, 2013; анализ в WebGPU: [Cinevva Part 21](https://app.cinevva.com/blog/2026-05-06-open-world-browser-part-21-visibility-buffer)). Проход 1 пишет `vis_id = ((inst_idx + 1) << 18) | (tri_id & 0x3FFFF)` в `R32Uint` + `Depth32Float`, используя `vertex_index / 3` и storage-пуллинг вершин/индексов (без `SHADER_PRIMITIVE_INDEX`). Проход 2 (resolve) читает `vis_id`, аналитически вычисляет перспективно-корректные барицентрические координаты, восстанавливает атрибуты и шейдит PBR + CSM + DDGI. | **Максимальная**: 100% переносимый WGSL, явная связь пикселя с `(instance_id, triangle_id, meshlet_id)`, тривиальная отладка (визуализация meshlets / треугольников / DDGI), полная совместимость с Lavapipe. | **Высокая**: 4 байта на пиксель против 24–32 байт классического G-Buffer; нулевая стоимость шейдинга при overdraw; работает на всех Vulkan/Lavapipe устройствах без необязательных расширений. | **Выбран для `gera-render`**. |

---

## 3. Dynamic Diffuse Global Illumination — DDGI (`gera-render`)

Источники:
- Majercik et al. (2019), *Dynamic Diffuse Global Illumination with Ray-Traced Irradiance Fields* ([NVIDIA Research](https://research.nvidia.com/publication/2019-05_dynamic-diffuse-global-illumination-ray-traced-irradiance-fields), [JCGT PDF](https://jcgt.org/published/0008/02/01/paper-lowres.pdf)).
- Morgan McGuire, *DDGI Overview & Optimization* ([overview.html](https://morgan3d.github.io/articles/2019-04-01-ddgi/overview.html), [optimization.html](https://morgan3d.github.io/articles/2019-04-01-ddgi/optimization.html)).

Архитектурное решение для `gera-render`:
1. **Объём зондов (`DdgiVolume`)**: регулярная 3D-сетка (`origin`, `spacing`, `dims: [nx, ny, nz]`).
2. **Октаэдрическое кодирование**: каждый зонд хранит тайл `8×8` (`6×6` внутренних текселей + 1-тексельная завёрнутая граница для бесшовной билинейной фильтрации) для **irradiance** (`vec4<f32>`: RGB + флаг активности) и **Chebyshev visibility moments** (`vec2<f32>`: среднее расстояние `mean` и средний квадрат `mean_sq`).
3. **Детерминированное обновление зондов**: в `wgpu 30` / Lavapipe аппаратный ray tracing (VK_KHR_ray_query) недоступен. Поэтому трассировка лучей выполняется на CPU детерминированно по сферической сетке Фибоначчи (`rays_per_probe`, 0 случайности) методом Möller–Trumbore по треугольникам сцены с ускорением по bounding sphere инстансов.
   - **Классификация зондов**: зонды с долей попаданий в обратные грани > 25% помечаются как `Inactive` и не участвуют в трилинейной интерполяции (устраняет артефакты внутри стен).
   - **Гистерезис**: сглаживание по параметру `hysteresis` (по умолчанию `0.0` для детерминированного первого кадра / `0.95` для динамического обновления).
   - **Хэш**: `ddgi_hash` (FNV-1a 64) фиксирует состояние всех зондов.
4. **Сэмплирование в VisBuffer Resolve**: трилинейный обход 8 соседних зондов с весами:
   - трилинейный вес позиции,
   - гладкий вес ориентации нормали `smooth backface weight`,
   - тест Чебышёва по моментам видимости (подавление light leaking через стены),
   - флаг активности зонда.

---

## 4. Метрики качества и верификация для ИИ-агентов

- **Побитовый детерминизм**:
  - `gera-nav`: два независимых построения навмеша → одинаковый `navmesh_hash`; два прогона A* + funnel → одинаковый `path_hash`; два прогона ORCA-толпы → одинаковый `crowd_hash`.
  - `gera-render`: два прогона VisBuffer + DDGI в headless Lavapipe → побитово идентичный PNG (совпадающий SHA-256) и `ddgi_hash`.
- **Сравнение с эталоном (SSIM / PSNR)**: собственная pure-Rust реализация в `gera-render::image_metrics` (PSNR в дБ, 8×8 блочный яркостный SSIM, MAE, RMSE, max channel diff) без тяжёлых зависимостей, интегрированная с декларативным ассертом `image_matches_reference` в `gera-test`.
