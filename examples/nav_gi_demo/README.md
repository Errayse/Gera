# `nav_gi_demo` — Навигация (`gera-nav`), Visibility Buffer и DDGI (Этап 12)

Демонстрационная сцена Этапа 12:
- **Навигация (`gera-nav`)**: построение детерминированного heightfield-навмеша, A* + funnel/string-pulling обход препятствий, локальное избегание ORCA/RVO2, запекание в `.gpk` (`AssetKind::NavMesh`, секция `GNV1`).
- **Visibility Buffer + DDGI (`gera-render`)**: `R32Uint` Visibility Buffer с Programmable Vertex Pulling (PVP), отложенный resolve с Cook-Torrance PBR, 3×3 PCF CSM тенями и 3D-сеткой октаэдрических зондов DDGI.
- **Эталонный PNG + SSIM/PSNR**: `reference_visbuffer_ddgi.png` (320×240) проверяется декларативным ассертом `image_matches_reference`.

## Команды

```bash
# Построить навмеш, проложить сглаженный путь и прогнать ORCA-толпу
gera nav --path --start -7,0,0 --goal 7,0,0 --crowd-agents 16

# Отрендерить Visibility Buffer + DDGI и сверить с эталоном (SSIM/PSNR)
gera render examples/nav_gi_demo/scene.json --visbuffer --ddgi --width 320 --height 240 \
  --out /tmp/vis_out.png --reference examples/nav_gi_demo/reference_visbuffer_ddgi.png

# Прогнать декларативный тест (nav_path_deterministic + image_matches_reference)
gera test examples/nav_gi_demo/scene.test.json

# Бенчмарки Этапа 12
gera bench --nav
gera bench --visbuffer
```
