# Персонаж и GPU-driven кадр (Этап 15)

Герой идёт вперёд, поднимается на ступень, прыгает, поворачивает и переходит в ragdoll; второй
персонаж делает несколько шагов и стоит. Звук прыжка и падения входит в бинарную контрольную точку.
Тот же сценарий используется для позднего входа клиента по UDP loopback.

```bash
gera test examples/character_gpu_demo/demo.test.json --json
gera character examples/character_gpu_demo/character.json --checkpoint-out /tmp/hero.gcp --replay-out /tmp/hero.grp
gera replay /tmp/hero.grp --scenario examples/character_gpu_demo/character.json
gera late-join --scenario examples/character_gpu_demo/character.json --ticks 240 --join-tick 120
gera gpu-frame --grid 8 --detail 32 --png /tmp/vis.png
```

Ассерты `demo.test.json`: `character_deterministic` (двойной прогон, одинаковый SHA-256, прыжок,
ragdoll), `replay_verified` (GRP1 и возобновление из GCP1 середины прогона, звук в точке),
`late_join_synced` (сервер и два клиента сходятся по хэшу), `gpu_driven_frame` (0 потерянных
кластеров, Hi-Z GPU = CPU, 0 байт readback в замеряемых кадрах).

Файлы: `character.json` — сценарий (схема `schemas/character.schema.json`, шаблон —
`gera character --print-demo`), `scene.json` — минимальная сцена для раннера тестов.
