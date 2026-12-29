# Единый рантайм и запечённые кластеры (Этап 14)

Игрок падает на пол, движется и прыгает; рядом падает мяч. На тике 50 скрипт перезагружается с сохранением состояния, на тике 60 некорректное обновление отклоняется. Сервер и клиент обмениваются данными через сеть с задержками и потерями.
`geometry.gpk` содержит заранее запечённый DAG кластеров.

```bash
gera test examples/unified_runtime_demo/demo.test.json --json
gera unified examples/unified_runtime_demo/scenario.json --summary
gera live examples/unified_runtime_demo/scenario.json --commands examples/unified_runtime_demo/live.jsonl --break-event jumped
gera clusters cull examples/unified_runtime_demo/geometry.gpk --backend auto
```

Файлы: `scenario.json` — полный сценарий; `scene.json` и `player.script.json` — начальные ассеты для режима `--watch`; `player_v2.json` — обновлённый скрипт; `live.jsonl` — команды live-сессии.
