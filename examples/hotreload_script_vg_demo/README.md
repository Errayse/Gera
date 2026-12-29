# Демо Этапа 13: hot-reload, скриптинг и виртуальная геометрия

Все команды запускаются из корня репозитория. Форматы описаны в `schemas/script.schema.json` и `schemas/reload.schema.json`.

```bash
# Скомпилировать скрипт и выполнить 20 детерминированных тиков
cargo run --release -p gera-cli -- script examples/hotreload_script_vg_demo/player.script.json --scene examples/hotreload_script_vg_demo/scene.json --ticks 20 --disasm

# Hot-reload по расписанию тиков с двойным запуском
cargo run --release -p gera-cli -- reload examples/hotreload_script_vg_demo/reload.json --verify
cargo run --release -p gera-cli -- reload --policy reset --verify

# Наблюдать отдельную копию каталога (scene.json, hud.ui.json, *.script.json, patch.gpk)
mkdir -p /tmp/gera-watch
cp examples/hotreload_script_vg_demo/{scene.json,hud.ui.json,player.script.json} /tmp/gera-watch/
cargo run --release -p gera-cli -- reload --watch /tmp/gera-watch --ticks 600 --interval-ms 100

# Виртуальная геометрия через Visibility Buffer (headless Vulkan / llvmpipe)
cargo run --release -p gera-cli -- render demo --virtual-geometry --tri-budget 3000 --lod-error 1 --width 640 --height 360 --out /tmp/gera-vg.png
cargo run --release -p gera-cli -- render examples/hotreload_script_vg_demo/geometry.scene.json --virtual-geometry --tri-budget 4000 --vis-mode meshlet_id --out /tmp/gera-vg-scene.png

# Декларативный интеграционный тест и экспорт схем
cargo run --release -p gera-cli -- test examples/hotreload_script_vg_demo/demo.test.json
cargo run --release -p gera-cli -- schema-export --out-dir schemas

# Отдельные бенчмарки (эти же секции входят в полный gera bench)
cargo run --release -p gera-cli -- bench --script
cargo run --release -p gera-cli -- bench --hot-reload
cargo run --release -p gera-cli -- bench --virtual-geometry
```

- `scene.json`, `hud.ui`.json, `player.script`.json — начальные ассеты.
- `reload.json` — сценарий: тик 5 — новая сцена и UI, тик 10 — замена скрипта через `.gpk`-оверлей, тик 12 — отклонённая некорректная сцена, тик 17 — удаление оверлея.
- `geometry.scene`.json — сцена из трёх сфер для виртуальной геометрии.
- `demo.test`.json — проверки детерминизма скрипта и hot-reload, а также бюджета треугольников с двойным рендером.
