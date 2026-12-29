# Демо Этапа 11: Скелетная анимация (`gera-anim`) и AI-native UI (`gera-ui`)

Пример демонстрирует детерминированную SoA-анимацию и декларативный HUD для ИИ-агентов:

- `hud.ui.json` — декларативное UI-дерево (Flexbox-подмножество, AccessKit-роли).
- `scene.json` — сцена с персонажем `@hero`.
- `scene.test.json` — интеграционный тест с ассертами `anim_pose_deterministic` и `ui_snapshot_valid`.

## Команды

```bash
# Инспекция детерминированной позы + блендинг на тике 23 и запекание в .gpk
gera anim --inspect --joints 16 --tick 23 --blend-weight 0.35 --gpk-out /tmp/hero_anim.gpk

# Снапшот UI-дерева в JSON и детерминированная растеризация в PNG
gera ui examples/anim_ui_demo/hud.ui.json --snapshot --png /tmp/hero_hud.png

# Прогон декларативного теста
gera test examples/anim_ui_demo/scene.test.json --json

# Бенчмарки анимации и UI
gera bench --anim
gera bench --ui
```
