# Исследование 08: Этап 6 — GPU-Driven AAA рендер (`gera-render`) поверх `wgpu 30`

Дата: **23 декабря 2026**  
Статус: **Принято к реализации (Этап 6)**  
Стек: `wgpu 30.0` (Vulkan + Mesa Lavapipe CPU Vulkan), `gera-math` (`glam`), `bytemuck`, `unsafe_code = "forbid"`.

---

## 1. Контекст и мотивация

На Этапе 4 крейт `gera-headless` обеспечил автономный offscreen-рендеринг сцен в PNG без X11/Winit, но использовал классическую схему **per-entity uniform draw**:
- Для каждой сущности создавался отдельный `vertex_buffer`, `index_buffer`, `uniform_buffer` и `BindGroup`.
- CPU вручную делал `N` вызовов `draw_indexed`.
- Не было ни GPU-отсечения (frustum / Hi-Z), ни теней (CSM), ни полноценного Cook-Torrance PBR, ни meshlet-кластеризации.

При масштабировании до **10 000+ инстансов** классический подход упирается в CPU draw-call overhead, аллокации дескрипторов и деградацию кадра. Задача Этапа 6 — создать отдельный AAA-крейт `gera-render` с **GPU-Driven пайплайном**, интегрировать его в `gera-headless` и `gera-cli bench`, сохранив 100% детерминизм и обратную совместимость.

---

## 2. Сравнение архитектурных подходов

Сравнение классического per-entity подхода и GPU-driven архитектуры Gera по двум ключевым критериям:

| Критерий | Classic Per-Entity Uniform Draw (`gera-headless` v1) | GPU-Driven Indirect + Meshlets + CSM + PBR (`gera-render` v2) |
|---|---|---|
| **1. Понятность для ИИ-агентов** | Императивный цикл по сущностям; нет декларативного описания проходов; в манифесте только 2D-боксы без GPU-телеметрии. | Декларативный `RenderGraph` с топологической валидацией и JSON-сводкой `RenderGraphSummary`; структурированная телеметрия `RenderStats` (`total_instances`, `visible_instances`, `culled_instances`, `indirect_draw_calls`, `meshlet_count`, `csm_cascades`, `hiz_mips`, `frame_time_ms`); побитовый детерминизм на Lavapipe. |
| **2. AAA-производительность** | `O(N)` bind groups, `O(N)` буферов и `O(N)` draw calls на CPU; на 10 000 объектах CPU тратит десятки мс на подготовку команд и аллокации. | **Нулевые per-entity bind groups**: единый мега-буфер геометрии + storage-буферы `GpuInstance` / `GpuMaterial`; GPU compute frustum + Hi-Z culling (`cull.wgsl`); отрисовка **10 000+ инстансов за ≤ 5 `draw_indexed_indirect` вызовов**; кластеризация на meshlets (`≤ 64` вершин, `≤ 126` треугольников) с bounding sphere и normal cone; Cook-Torrance PBR + 3-каскадные CSM-тени с 3×3 PCF. |

### Почему именно такой дизайн GPU-Driven конвейера в Gera

1. **Мега-буфер примитивов + подсчётная сортировка по `mesh_id` (O(N))**:
   - Все базовые примитивы (`Cube`, `Sphere`, `Cylinder`, `Plane`, `Capsule`) лежат в одном `vertex_buffer` (`PbrVertex`: `position`, `normal`, `uv`, `tangent`) и одном `index_buffer`.
   - При загрузке кадра инстансы сортируются по `mesh_id` линейным counting sort (`O(N)`), что даёт:
     - детерминированный порядок инстансов,
     - непересекающиеся диапазоны `[base_instance_offset .. base_instance_offset + capacity]` в `visible_indices`,
     - возможность в `cull.wgsl` писать видимые индексы через один `atomicAdd(&draw_args[mesh_id].instance_count, 1u)` **без второго префиксного прохода (prefix sum)** и без race conditions,
     - отрисовку всего мира за `≤ 5` вызовов `draw_indexed_indirect`.
2. **Meshlets (64v / 126t)**:
   - Геометрия каждого примитива разбивается на компактные кластеры `Meshlet` (`max_vertices = 64`, `max_triangles = 126`), для каждого вычисляются `bounding_sphere` и `cone_axis_cutoff` для frustum и backface cone culling. Это подготавливает прямой мост к hardware Mesh Shaders и Nanite-подобному LOD на следующих этапах.
3. **Cascaded Shadow Maps (CSM, 3 каскада, PSSM `λ = 0.75`)**:
   - Каскады вычисляются по Practical Split Scheme, границы каждого каскада стабилизируются через bounding sphere + texel snapping в light-space, что устраняет «плавание» (shimmering) теней при движении камеры.
   - В `pbr.wgsl` используется `textureSampleCompareLevel` (3×3 PCF) + normal-offset bias — безопасно для неединообразного control flow в WGSL.
4. **Декларативный `RenderGraph`**:
   - Каждый проход (`shadow_csm`, `gpu_cull`, `main_pbr_indirect`, `hiz_build`) объявляет читаемые и записываемые ресурсы.
   - Топологическая сортировка проверяет отсутствие циклов и публикует `RenderGraphSummary` в JSON — ИИ-агент видит точную структуру кадра без чтения Rust-кода.

---

## 3. Ограничения Lavapipe и 100% паритет Hardware Vulkan ↔ Headless CI

Mesa Lavapipe — программная реализация Vulkan 1.3 на CPU, обеспечивающая headless-рендеринг в CI и контейнерах без GPU. У неё есть ряд практических ограничений, которые Gera учитывает на уровне архитектуры:

1. **Отсутствие непереносимых расширений в базовом профиле**:
   - Не требуются `MULTI_DRAW_INDIRECT_COUNT`, `MESH_SHADER`, `FLOAT32_FILTERABLE` или bindless texture arrays.
   - Используются исключительно стандартные возможности ядра WebGPU / Vulkan 1.1: `draw_indexed_indirect`, storage buffers, compute shaders, `Depth32Float` 2D array textures и `R32Float` storage textures для Hi-Z пирамиды.
2. **Hi-Z чтение через `textureLoad` без float32-фильтрации**:
   - Мип-уровни Hi-Z (`R32Float`) строятся compute-шейдером `hiz.wgsl` (редукция `max` 2×2 из `Depth32Float` в мип 0 и далее по мип-цепочке) и читаются через `textureLoad`, что исключает зависимость от `FLOAT32_FILTERABLE`.
3. **Умеренный размер shadow map по умолчанию**:
   - Для headless/CI по умолчанию используется `512×512 × 3` каскада (настраивается через `GeraRenderOptions::shadow_map_size`), что даёт чёткие мягкие тени при быстром выполнении на CPU Lavapipe.
4. **Побитовый детерминизм**:
   - Детерминированный порядок сортировки инстансов, фиксированный формат буферов `#[repr(C)]`, стандартный `CompareFunction::Less` для непрозрачной геометрии, отсутствие случайных шумов в шейдерах.
   - Два независимых запуска рендера одной сцены на Lavapipe гарантированно дают **побитово идентичный RGBA8 буфер** (покрыто интеграционным тестом `headless_render_is_bitwise_deterministic`).
