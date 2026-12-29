# Benchmark 1: `bench_coop_arena` (Cooperative Multiplayer Arena)

Эталонный мини-проект-бенчмарк для проверки ИИ-агентом детерминированного мультиплеера, физики контактов и процедурного аудио в одном цикле.

## Состав сцены
- `arena_floor` — статическая площадка 24×24 м.
- `player_1` (client 0) и `player_2` (client 1) — два игрока с `net.authority = "client_predicted"` и раздельными вводами.
- `beacon` — центральная точка захвата с пространственными SFX (`beacon_chime`, `capture_ping`).

## Команды проверки
```bash
gera validate examples/bench_coop_arena/scene.json
gera test examples/bench_coop_arena/scene.test.json --net-clients 2 --net-latency-ticks 2 --net-loss-pct 5
gera render examples/bench_coop_arena/scene.json --out /tmp/bench_coop_arena.png
```
