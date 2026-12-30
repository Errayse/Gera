# GPU-LOD, открытый мир, ragdoll и сетевой персонаж (Этап 16)

Демо проверяет четыре части Этапа 16 одним раннером:

- `gpu_lod_exact` — LOD-срез DAG выбирается на GPU (без CPU-списка кандидатов) и побитно совпадает с CPU-эталоном;
- `open_world_streamed` — сжатые страницы читаются с диска (.gpk) по GPU-обратной связи в бюджете 512 КБ, тайлы с Floating Origin на координатах ~1e7 м;
- `ragdoll_within_limits` — ragdoll из твёрдых тел держит шарниры и пределы swing/twist, поза записывается в скелет, IK стоп и толкание ящика;
- `net_character_synced` — герой и NPC по сети с 10 % потерь, шифрование ChaCha20-Poly1305, задержка ввода по RTT, интерполяция, ресинк после намеренной порчи клиента; итоговые хэши равны.

```bash
gera test examples/phase16_demo/demo.test.json --json
gera ragdoll --scenario examples/phase16_demo/character.json
gera net-character --scenario examples/phase16_demo/character.json --loss-pct 10
gera gpu-lod --grid 12
gera open-world --frames 24
```

Файлы: `character.json` — сценарий (шаблон — `gera character --print-demo`; ящик `crate` — динамическое тело для толкания), `scene.json` — минимальная сцена для раннера.
