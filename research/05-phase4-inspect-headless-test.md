# Исследование перед Этапом 4: инспекция ECS (`gera-inspect`), offscreen-рендер (`gera-headless`) и декларативный тест-раннер (`gera-test`)

**Дата:** 22 декабря 2026  
**Статус:** актуально для `bevy_ecs 0.20.1`, `wgpu 30.0.2`, `Mesa llvmpipe (Vulkan 1.4.305)`, `Rust 1.100.1`  
**Цель:** зафиксировать архитектурные решения перед реализацией Этапа 4: (1) `gera-inspect` без прямых зависимостей от Bevy, (2) автономный offscreen-рендерер `gera-headless` на `wgpu 30` + Lavapipe без X11/Winit, (3) декларативный раннер `gera-test` с рандомизацией расписания Bevy 0.20.1, пространственным графом контактов и pure-Rust Golden PNG diff.

---

## 1. Архитектура `gera-inspect`: delta-first инспекция, BRP-совместимый JSON-RPC 2.0 и транзакционность

### 1.1 Изоляция от Bevy (0 прямых зависимостей от `bevy_*`)
`gera-inspect` зависит исключительно от `gera-core`, `gera-schema`, `serde`, `serde_json` и `thiserror`. Вся работа с ECS проходит через фасад `GeraApp`, `WorldSnapshot` и `WorldCheckpoint`. Это гарантирует:
- быструю пересборку крейта инспекции;
- стабильность протокола при обновлении внутренних версий Bevy;
- возможность проверять граф зависимостей через `cargo tree -p gera-inspect --depth 1`.

### 1.2 Delta-first наблюдение (`gera.observe`)
Главная проблема классических инспекторов (включая сырой Bevy Remote Protocol) для ИИ-агентов — переполнение контекстного окна полными дампами мира на каждом шаге.  
`GeraInspector` хранит кольцевую историю снимков по тикам (`BTreeMap<u64, WorldSnapshot>`) и реализует `observe(since_tick, selector)`:
- вычисляет базовый снимок на `since_tick` (или ближайший предшествующий) и текущий снимок;
- при наличии `selector` фильтрует сущности по семантическому селектору (`tag:actor`, `@player`, `near(...)`);
- возвращает компактный `ObservationDelta`:
  - `from_tick`, `to_tick`, `elapsed_secs`;
  - `spawned`: только вновь появившиеся сущности;
  - `despawned`: только `id`/`name` удалённых сущностей;
  - `changed`: только сущности с реальными изменениями полей (`transform`, `velocity`, `world_aabb`, `tags`, `components`), причём для каждой сущности сериализуются **только изменившиеся поля**.

### 1.3 Транзакционные чекпоинты (`gera.snapshot` / `gera.restore`)
Для безопасного «what-if» тестирования агентом в `gera-core` добавляется `WorldCheckpoint`, сохраняющий:
- конфигурацию, `FixedClock`, гравитацию, состояние `WorldRng` (`ChaCha8Rng`);
- все сущности с точным сохранением их `EntityId`, трансформаций, AABB, кинематики, мешей, материалов и компонентов;
- камеры, источники света, зарегистрированные механики, очередь/лог ввода и эмиттированные события.

`GeraInspector::snapshot() -> u64` сохраняет чекпоинт под монотонно растущим ID, а `restore(id)` полностью откатывает мир и историю наблюдений к сохранённой точке.

### 1.4 JSON-RPC 2.0 + BRP-совместимость + HTTP/1.1 без лишних крейтов
Диспетчер `handle_json_rpc(&mut self, req: &str) -> String` реализует стандарт JSON-RPC 2.0 (коды `-32700`, `-32600`, `-32601`, `-32602`, `-32000`) для:
- нативных методов Gera: `gera.query`, `gera.observe`, `gera.mutate`, `gera.inject_input`, `gera.step`, `gera.snapshot`, `gera.restore`, `gera.lint_spatial`;
- BRP-совместимых алиасов (Bevy Remote Protocol): `world.query`, `world.get_components`, `world.spawn_entity`, `world.despawn_entity`, `world.list_components`, `rpc.discover`.

Транспорт `serve_http(addr)` построен поверх `std::net::TcpListener` (HTTP/1.1 `POST /`, парсинг `Content-Length`, ответ `application/json`) — **0 дополнительных сетевых/асинхронных крейтов** (`tokio`/`hyper`/`axum` не требуются).

---

## 2. Автономный offscreen-рендерер `gera-headless` (`wgpu 30` + Lavapipe)

### 2.1 Почему автономный `wgpu 30`, а не `bevy_render`
Подключение `bevy_render` + `bevy_pbr` + `bevy_asset` тянет более 150 крейтов, требует тяжелой инициализации `RenderApp` и привязывается к внутреннему пайплайну Bevy.  
Вместо этого `gera-headless` принимает чистый `&WorldSnapshot` (включающий `mesh: Option<MeshSpec>`, `material: Option<MaterialSpec>`, `transform`, `world_aabb`, `cameras`, `lights`) и рендерит его напрямую на `wgpu 30.0` с минимальным набором фич:
```toml
wgpu = { version = "30.0", default-features = false, features = ["std", "parking_lot", "vulkan", "wgsl"] }
```
На Linux-контейнере без GPU и X11 `wgpu` автоматически выбирает CPU-драйвер **Mesa `llvmpipe` (Vulkan 1.4.305)** через `wgpu::Backends::VULKAN`, не создавая окно и не требуя `winit`/`DISPLAY`.

### 2.2 Пайплайн, процедурные меши и шейдер WGSL
- **Буферы:** цветовая текстура `Rgba8UnormSrgb` (`RENDER_ATTACHMENT | COPY_SRC`) + буфер глубины `Depth32Float` (`RENDER_ATTACHMENT`), выгрузка пикселей через staging-буфер с выравниванием `COPY_BYTES_PER_ROW_ALIGNMENT = 256` и запись в PNG крейтом `png`.
- **Геометрия:** процедурные генераторы треугольных мешей с нормалями для всех примитивов `MeshSpec`: `Box`, `Sphere` (UV-сфера), `Cylinder`, `Capsule`, `Plane`, а для `Sculta`/`Gltf` (до Этапа 5) — прокси-параллелепипед по `local_aabb`.
- **Освещение (WGSL):** полусферический ambient (небо/земля) + до 4 источников света из сцены (направленные `directional` и точечные `point`) с диффузным Lambert + мягким Blinn-Phong бликом, зависящим от `roughness`/`metallic`, плюс `emissive`.

### 2.3 Режимы рендера и JSON-манифест
- `RenderView::Single { camera: Option<String> }`: именованная камера из сцены, активная камера или автоматическая изометрическая камера по общему AABB сцены.
- `RenderView::Quad`: студийный 2×2 контакт-лист (**Front / Right / Top / Iso**) с автофреймингом всей сцены или подмножества `--focus <selector>` и чёткими разделительными линиями (1 px) между панелями.
- **`RenderManifest` (JSON):** метаданные адаптера (`adapter_name`, `backend`), параметры каждой панели (позиция камеры, `look_at`, `fov_deg`, `viewport`), список видимых в фрустуме сущностей с их 2D screen-space bounding boxes (`[x_min, y_min, x_max, y_max]` в пикселях) и глубиной центра.

---

## 3. Декларативный тест-раннер `gera-test`, рандомизация расписания и пространственный граф

### 3.1 Пространственный граф контактов (Spatial Contact Graph)
Реализован в `gera-inspect::spatial` и переиспользуется в `gera-test`:
Для каждой пары сущностей с непустыми `world_aabb` вычисляется знаковая дистанция по осям `dx, dy, dz`:
- **`Intersecting`:** строгое перекрытие по всем 3 осям глубже `penetration_eps` (по умолчанию `1e-3` м) — фиксируется вектор и глубина проникновения `penetration_depth`.
- **`Contact`:** не пересекаются глубже `penetration_eps`, но минимальная дистанция между AABB `<= contact_eps` (по умолчанию `0.02` м).
- **`NearGap`:** `contact_eps < distance <= near_gap_max` (по умолчанию `0.5` м) — диагностирует «парящие» объекты и микрозазоры.
- **`Disjoint`:** `distance > near_gap_max`.

На основе графа вычисляются ассерты `NoInterpenetration`, `Contact`, `NoFloating` (сущность имеет опору снизу с зазором `<= max_gap`).

### 3.2 Нативная рандомизация расписания Bevy 0.20.1 (`--randomize-schedule`)
В `Cargo.toml` воркспейса для `bevy_ecs = "0.20.1"` включается фича `debug`, открывающая `ScheduleBuildSettings::shuffle_seed: Option<u64>`.
В `BevyHeadlessAdapter` расписание `FixedUpdate` настраивается на `ExecutorKind::SingleThreaded` и получает `shuffle_seed: config.schedule_shuffle_seed`.  
При запуске `gera test --randomize-schedule --schedule-seeds N` раннер прогоняет тест с `N` различными сидами перетасовки систем и проверяет, что:
1. все ассерты проходят на каждом сиде;
2. финальный `WorldSnapshot` побитово идентичен эталонному прогону (детектирует скрытые гонки порядка систем).

### 3.3 Pure-Rust Golden PNG diff
Модуль `gera_test::golden` декодирует два PNG-файла в RGBA8 и без внешних библиотек вычисляет:
- **MAE** (Mean Absolute Error, `0..255` и нормализованная `0..1`);
- **RMSE** (Root Mean Square Error);
- **PSNR** (Peak Signal-to-Noise Ratio в дБ, `inf` для идентичных изображений);
- **max_channel_diff** (максимальное расхождение по каналу);
- **SSIM** (упрощённый глобально-блочный индекс структурного сходства по яркости BT.601 в окнах 8×8);
- опциональную генерацию diff-изображения (усиленная карта расхождений в PNG) для визуального разбора регрессий.
