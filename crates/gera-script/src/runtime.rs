//! Рантайм, объединяющий сцену, UI, скрипты ECS и детерминированный hot-reload.

use std::collections::BTreeMap;
use std::sync::Arc;

use gera_assets::{AssetVfs, ReloadKind, ReloadRecord};
use gera_ecs::World;
use gera_schema::SceneSpec;
use gera_ui::{UiNodeSpec, UiTree, UiTreeSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::spec::Fixed;
use crate::vm::{
    ExecutionContext, Program, ScriptEntity, ScriptEvent, ScriptRunReport, StableHash,
    script_entities, spawn_script_entity,
};

/// Политика переноса состояния при hot-reload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReloadPolicy {
    /// Сохранить изменённые симуляцией значения; применить только изменённые автором поля.
    #[default]
    Preserve,
    /// Сбросить симуляцию к новым данным ассетов (как при холодном старте).
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimeBindings {
    pub scene: String,
    pub ui: Option<String>,
    /// Явный список скриптов; пустой список означает автоматическое обнаружение всех script-ассетов.
    pub scripts: Vec<String>,
}

impl Default for RuntimeBindings {
    fn default() -> Self {
        Self {
            scene: "scene.json".to_owned(),
            ui: Some("hud.ui.json".to_owned()),
            scripts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthoredEntity {
    tags: Vec<String>,
    fields: BTreeMap<String, Fixed>,
}

struct Loaded {
    scene: SceneSpec,
    authored: BTreeMap<String, AuthoredEntity>,
    ui_spec: Option<UiTreeSpec>,
    ui: Option<UiTree>,
    scripts: BTreeMap<String, Arc<Program>>,
}

fn required(vfs: &AssetVfs, name: &str) -> Result<Vec<u8>, String> {
    vfs.read(name)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ассет '{name}' не найден"))
}

fn fixed(name: &str, v: f64) -> Result<Fixed, String> {
    Fixed::from_f64(v).ok_or_else(|| format!("поле '{name}': число {v} вне диапазона Q32.32"))
}

fn parse_ui(name: &str, bytes: &[u8]) -> Result<UiTreeSpec, String> {
    let spec: UiTreeSpec = serde_json::from_slice(bytes).map_err(|e| format!("{name}: {e}"))?;
    UiTree::from_spec(&spec).map_err(|e| format!("{name}: {e}"))?;
    Ok(spec)
}

fn load(
    vfs: &AssetVfs,
    bindings: &RuntimeBindings,
    previous: Option<(&Loaded, &[gera_assets::AssetChange])>,
) -> Result<Loaded, String> {
    // Клонирование здесь не требуется для содержимого VFS; переиспользуем разобранные части,
    // если соответствующий ассет не изменился.
    let changed = |name: &str| -> bool {
        previous.is_none_or(|(_, changes)| changes.iter().any(|c| c.name == name))
    };
    let (scene, authored) = match previous {
        Some((p, _)) if !changed(&bindings.scene) => (p.scene.clone(), p.authored.clone()),
        _ => {
            let bytes = required(vfs, &bindings.scene)?;
            let scene = gera_assets::hot_reload::parse_reload_scene(&bindings.scene, &bytes)?;
            let placements =
                gera_scene::resolve_scene_placements(&scene.entities).map_err(|e| e.to_string())?;
            let mut authored = BTreeMap::new();
            for p in placements {
                let e = &scene.entities[p.index];
                let mut fields = BTreeMap::new();
                for (k, v) in &e.components {
                    if let Some(n) = v.as_f64() {
                        fields.insert(k.clone(), fixed(k, n)?);
                    } else if let Some(b) = v.as_bool() {
                        fields.insert(k.clone(), if b { Fixed::ONE } else { Fixed::ZERO });
                    }
                }
                for i in 0..3 {
                    let axis = ["x", "y", "z"][i];
                    for (prefix, arr) in [
                        ("position", p.transform.position),
                        ("rotation", p.transform.rotation_deg),
                        ("scale", p.transform.scale),
                    ] {
                        let key = format!("{prefix}.{axis}");
                        let value = fixed(&key, f64::from(arr[i]))?;
                        fields.insert(key, value);
                    }
                }
                let mut tags = e.tags.clone();
                tags.sort();
                tags.dedup();
                authored.insert(e.name.clone(), AuthoredEntity { tags, fields });
            }
            (scene, authored)
        }
    };

    let (ui_spec, ui) = match &bindings.ui {
        None => (None, None),
        Some(name) => {
            let spec = match previous {
                Some((p, _)) if !changed(name) => p.ui_spec.clone(),
                _ => match vfs.read(name).map_err(|e| e.to_string())? {
                    Some(bytes) => Some(parse_ui(name, &bytes)?),
                    None => {
                        if previous.is_some_and(|(p, _)| p.ui_spec.is_some()) {
                            return Err(format!("нельзя удалить активный UI '{name}'"));
                        }
                        None
                    }
                },
            };
            let tree = match &spec {
                Some(s) => Some(UiTree::from_spec(s).map_err(|e| e.to_string())?),
                None => None,
            };
            (spec, tree)
        }
    };

    let mut script_names = bindings.scripts.clone();
    if script_names.is_empty() {
        script_names = vfs
            .versioned_assets()
            .into_iter()
            .filter(|a| a.kind == ReloadKind::Script && a.sha256.is_some())
            .map(|a| a.name)
            .collect();
    }
    script_names.sort();
    script_names.dedup();

    let mut scripts: BTreeMap<String, Arc<Program>> = BTreeMap::new();
    let mut internal = std::collections::BTreeSet::new();
    for name in script_names {
        let program = match previous {
            Some((p, _)) if !changed(&name) && p.scripts.contains_key(&name) => {
                Arc::clone(&p.scripts[&name])
            }
            _ => {
                let bytes = required(vfs, &name)?;
                Arc::new(Program::parse(&bytes).map_err(|e| format!("{name}: {e}"))?)
            }
        };
        if !internal.insert(program.name().to_owned()) {
            return Err(format!(
                "несколько скриптов имеют одинаковое имя '{}'",
                program.name()
            ));
        }
        scripts.insert(name, program);
    }

    // Проверяем остальные UI и скрипты из оверлеев, даже если они сейчас не активны.
    if let Some((_, changes)) = previous {
        for c in changes {
            if c.new_sha256.is_none() {
                continue;
            }
            match c.kind {
                ReloadKind::Ui if bindings.ui.as_deref() != Some(c.name.as_str()) => {
                    parse_ui(&c.name, &required(vfs, &c.name)?)?;
                }
                ReloadKind::Script if !scripts.contains_key(&c.name) => {
                    Program::parse(&required(vfs, &c.name)?)
                        .map_err(|e| format!("{}: {e}", c.name))?;
                }
                _ => {}
            }
        }
    }

    Ok(Loaded {
        scene,
        authored,
        ui_spec,
        ui,
        scripts,
    })
}

fn fresh_world(loaded: &Loaded) -> Result<World, String> {
    let mut world = World::new();
    for (name, a) in &loaded.authored {
        spawn_script_entity(&mut world, name.clone(), &a.tags, a.fields.clone())
            .map_err(|e| e.to_string())?;
    }
    Ok(world)
}

fn preserve_world(old_world: &World, old: &Loaded, new: &Loaded) -> Result<World, String> {
    let mut old_entities: BTreeMap<String, (ScriptEntity, Vec<String>)> = BTreeMap::new();
    for e in script_entities(old_world) {
        if let Some(s) = old_world.get::<ScriptEntity>(e) {
            let tags = old
                .authored
                .get(&s.name)
                .map(|a| a.tags.clone())
                .unwrap_or_default();
            old_entities.insert(s.name.clone(), (s.clone(), tags));
        }
    }
    let mut world = World::new();
    for (name, a) in &new.authored {
        let (data, tags) = match (old_entities.remove(name), old.authored.get(name)) {
            (Some((mut current, _)), Some(before)) => {
                let keys: std::collections::BTreeSet<&String> =
                    before.fields.keys().chain(a.fields.keys()).collect();
                for k in keys {
                    if before.fields.get(k) != a.fields.get(k) {
                        match a.fields.get(k) {
                            Some(v) => {
                                current.fields.insert(k.clone(), *v);
                            }
                            None => {
                                current.fields.remove(k);
                            }
                        }
                    }
                }
                (current, a.tags.clone())
            }
            _ => (
                ScriptEntity {
                    name: name.clone(),
                    fields: a.fields.clone(),
                    state: BTreeMap::new(),
                },
                a.tags.clone(),
            ),
        };
        let e = spawn_script_entity(&mut world, name.clone(), &tags, data.fields)
            .map_err(|e| e.to_string())?;
        if let Some(s) = world.get_mut::<ScriptEntity>(e) {
            s.state = data.state;
        }
    }

    // Миграция состояния скриптов по внутренним именам.
    for (asset, p) in &new.scripts {
        let unchanged = old
            .scripts
            .get(asset)
            .is_some_and(|o| o.script_hash() == p.script_hash());
        if !unchanged {
            p.migrate_state(&mut world, true);
        }
    }
    let active: std::collections::BTreeSet<&str> = new.scripts.values().map(|p| p.name()).collect();
    for e in script_entities(&world) {
        if let Some(s) = world.get_mut::<ScriptEntity>(e) {
            s.state.retain(|name, _| {
                active.contains(name.as_str()) || !old.scripts.values().any(|p| p.name() == name)
            });
        }
    }
    Ok(world)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityScriptSnapshot {
    pub tags: Vec<String>,
    pub fields: BTreeMap<String, Fixed>,
    pub state: BTreeMap<String, BTreeMap<String, Fixed>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSnapshot {
    pub scene: String,
    pub simulation_ticks: u64,
    pub entities: BTreeMap<String, EntityScriptSnapshot>,
    pub pending_events: Vec<serde_json::Value>,
    pub ui_texts: BTreeMap<String, String>,
    pub scripts: BTreeMap<String, String>,
    pub state_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeTickReport {
    pub tick: u64,
    pub reloads: Vec<ReloadRecord>,
    pub scripts: Vec<ScriptRunReport>,
    pub events: Vec<ScriptEvent>,
}

/// Живой детерминированный рантайм. Изменения применяются перед выполнением указанного тика.
pub struct HotRuntime {
    vfs: AssetVfs,
    bindings: RuntimeBindings,
    policy: ReloadPolicy,
    seed: u64,
    tick: u64,
    epoch: u64,
    world: World,
    loaded: Loaded,
    incoming: Vec<ScriptEvent>,
    event_hash: StableHash,
    event_count: u64,
}

impl HotRuntime {
    pub fn new(
        mut vfs: AssetVfs,
        bindings: RuntimeBindings,
        policy: ReloadPolicy,
        seed: u64,
    ) -> Result<Self, String> {
        vfs.enable_hot_reload().map_err(|e| e.to_string())?;
        let loaded = load(&vfs, &bindings, None)?;
        let world = fresh_world(&loaded)?;
        let mut rt = Self {
            vfs,
            bindings,
            policy,
            seed,
            tick: 0,
            epoch: 0,
            world,
            loaded,
            incoming: Vec::new(),
            event_hash: StableHash::default(),
            event_count: 0,
        };
        rt.update_ui()?;
        Ok(rt)
    }

    pub fn vfs(&self) -> &AssetVfs {
        &self.vfs
    }
    pub fn vfs_mut(&mut self) -> &mut AssetVfs {
        &mut self.vfs
    }
    pub fn world(&self) -> &World {
        &self.world
    }
    pub fn scene(&self) -> &SceneSpec {
        &self.loaded.scene
    }
    pub fn ui(&self) -> Option<&UiTree> {
        self.loaded.ui.as_ref()
    }
    pub fn current_policy(&self) -> ReloadPolicy {
        self.policy
    }
    pub fn tick(&self) -> u64 {
        self.tick
    }
    pub fn event_count(&self) -> u64 {
        self.event_count
    }

    /// Отправить внешнее событие, которое будет получено на следующем тике.
    pub fn send_event(&mut self, name: impl Into<String>, value: Fixed) {
        self.incoming.push(ScriptEvent {
            name: name.into(),
            source: "$host".to_owned(),
            value,
            tick: self.tick,
        });
    }

    /// Выполнить один тик: сначала граница hot-reload, затем скрипты.
    pub fn step(&mut self) -> Result<RuntimeTickReport, String> {
        let tick = self.tick;
        let policy = self.policy;
        let bindings = &self.bindings;
        let world = &mut self.world;
        let loaded = &mut self.loaded;
        let incoming = &mut self.incoming;
        let epoch = &mut self.epoch;
        let event_hash = &mut self.event_hash;
        let event_count = &mut self.event_count;

        let reloads = self
            .vfs
            .apply_reloads(tick, |candidate, changes| {
                let mut next = load(candidate, bindings, Some((&*loaded, changes)))?;
                if policy == ReloadPolicy::Reset {
                    *world = fresh_world(&next)?;
                    incoming.clear();
                    *epoch = tick;
                    *event_hash = StableHash::default();
                    *event_count = 0;
                } else {
                    let scene_changed = changes.iter().any(|c| c.name == bindings.scene);
                    let scripts_changed = loaded.scripts.len() != next.scripts.len()
                        || loaded.scripts.iter().any(|(k, p)| {
                            next.scripts
                                .get(k)
                                .is_none_or(|n| n.script_hash() != p.script_hash())
                        });
                    if scene_changed || scripts_changed {
                        *world = preserve_world(world, loaded, &next)?;
                    }
                    // Не пересоздаём UI без необходимости.
                    if let Some(ui_name) = &bindings.ui
                        && !changes.iter().any(|c| &c.name == ui_name)
                    {
                        std::mem::swap(&mut next.ui, &mut loaded.ui);
                    }
                }
                *loaded = next;
                Ok(())
            })
            .map_err(|e| e.to_string())?;

        let incoming = self.incoming.clone();
        let mut outgoing = Vec::new();
        let mut scripts = Vec::new();
        let simulation_tick = tick - self.epoch;
        for p in self.loaded.scripts.values() {
            let ctx = ExecutionContext {
                tick: simulation_tick,
                seed: self.seed,
                incoming: &incoming,
            };
            let report = p
                .execute(&mut self.world, &ctx, &mut outgoing)
                .map_err(|e| e.to_string())?;
            scripts.push(report);
        }
        for e in &outgoing {
            self.event_hash.str(&e.name);
            self.event_hash.str(&e.source);
            self.event_hash.u64(e.value.0 as u64);
            self.event_hash.u64(e.tick);
        }
        self.event_count += outgoing.len() as u64;
        self.incoming = outgoing.clone();
        self.tick += 1;
        self.update_ui()?;
        Ok(RuntimeTickReport {
            tick,
            reloads,
            scripts,
            events: outgoing,
        })
    }

    fn update_ui(&mut self) -> Result<(), String> {
        let (Some(spec), Some(tree)) = (&self.loaded.ui_spec, &mut self.loaded.ui) else {
            return Ok(());
        };
        let mut lookup: BTreeMap<&str, &ScriptEntity> = BTreeMap::new();
        for e in script_entities(&self.world) {
            if let Some(s) = self.world.get::<ScriptEntity>(e) {
                lookup.insert(s.name.as_str(), s);
            }
        }
        let mut stack: Vec<&UiNodeSpec> = vec![&spec.root];
        while let Some(n) = stack.pop() {
            if let Some(text) = &n.text
                && text.contains('{')
            {
                let rendered = render_template(text, &lookup, self.tick - self.epoch);
                tree.set_text(&n.id, rendered).map_err(|e| e.to_string())?;
            }
            stack.extend(n.children.iter());
        }
        Ok(())
    }

    pub fn snapshot(&mut self) -> RuntimeSnapshot {
        let mut entities = BTreeMap::new();
        let mut h = StableHash::default();
        h.bytes(b"gera-hot-runtime-v1");
        h.u64(self.tick - self.epoch);
        h.u64(self.seed);
        for e in script_entities(&self.world) {
            if let Some(s) = self.world.get::<ScriptEntity>(e) {
                let tags = self
                    .loaded
                    .authored
                    .get(&s.name)
                    .map(|a| a.tags.clone())
                    .unwrap_or_default();
                h.str(&s.name);
                for t in &tags {
                    h.str(t);
                }
                h.u64(s.fields.len() as u64);
                for (k, v) in &s.fields {
                    h.str(k);
                    h.u64(v.0 as u64);
                }
                for (script, state) in &s.state {
                    h.str(script);
                    for (k, v) in state {
                        h.str(k);
                        h.u64(v.0 as u64);
                    }
                }
                entities.insert(
                    s.name.clone(),
                    EntityScriptSnapshot {
                        tags,
                        fields: s.fields.clone(),
                        state: s.state.clone(),
                    },
                );
            }
        }
        let mut ui_texts = BTreeMap::new();
        if let Some(ui) = &self.loaded.ui {
            for n in ui.nodes() {
                if let Some(t) = &n.text {
                    ui_texts.insert(n.id.clone(), t.clone());
                }
            }
        }
        for (k, v) in &ui_texts {
            h.str(k);
            h.str(v);
        }
        let scripts: BTreeMap<String, String> = self
            .loaded
            .scripts
            .iter()
            .map(|(k, p)| (k.clone(), p.script_hash().to_owned()))
            .collect();
        for (k, v) in &scripts {
            h.str(k);
            h.str(v);
        }
        let mut pending_events = Vec::new();
        for e in &self.incoming {
            h.str(&e.name);
            h.str(&e.source);
            h.u64(e.value.0 as u64);
            pending_events.push(serde_json::json!({
                "name": e.name,
                "source": e.source,
                "value": e.value,
            }));
        }
        h.u64(self.event_hash.0);
        let scene_bytes = serde_json::to_vec(&self.loaded.scene).unwrap_or_default();
        h.bytes(&scene_bytes);
        RuntimeSnapshot {
            scene: self.loaded.scene.name.clone(),
            simulation_ticks: self.tick - self.epoch,
            entities,
            pending_events,
            ui_texts,
            scripts,
            state_hash: h.hex(),
        }
    }
}

fn render_template(text: &str, lookup: &BTreeMap<&str, &ScriptEntity>, tick: u64) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = &after[..end];
        if key == "tick" {
            out.push_str(&tick.to_string());
        } else if let Some((entity, field)) = key.split_once(':') {
            if let Some(v) = lookup.get(entity).and_then(|e| e.fields.get(field)) {
                out.push_str(&format_fixed(*v));
            } else {
                out.push_str(&rest[start..start + end + 2]);
            }
        } else {
            out.push_str(&rest[start..start + end + 2]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn format_fixed(v: Fixed) -> String {
    let f = v.to_f64();
    if f.fract() == 0.0 {
        format!("{f:.0}")
    } else {
        format!("{f:.3}")
    }
}
