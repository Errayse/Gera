# Benchmark 2: `bench_physics_tower` (Physics & Headless Visual MCP Benchmark)

Эталонный мини-проект-бенчмарк для проверки 1-turn цикла ИИ-агента через `gera_step_observe_render` (ввод + физика столкновений + аудио + headless PBR+CSM PNG).

## Состав сцены
- `ground` — статическое основание 18×18 м.
- `block_base`, `block_mid`, `block_top` — трёхъярусная башня из блоков с PBR-материалами и тенями CSM.
- `striker` — металлический шар, запускаемый действием `launch` и вызывающий `impact_thud` при сближении/ударе.

## Команды проверки
```bash
gera validate examples/bench_physics_tower/scene.json
gera test examples/bench_physics_tower/scene.test.json
gera render examples/bench_physics_tower/scene.json --ticks 24 --out /tmp/bench_physics_tower.png
```

## Fused MCP Workflow (`gera mcp`)
1. `gera_load_scene` (`path: "examples/bench_physics_tower/scene.json"`)
2. `gera_step_observe_render` (`inputs: [{ "action": "launch", "pressed": true }], ticks: 24, render: true`)
