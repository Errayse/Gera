//! Единый детерминированный рантайм: gera-script + hot-reload внутри GeraApp.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gera_assets::{AssetVfs, ReloadChange, ReloadKind, ReloadRecord, ReloadTransaction};
use gera_core::unified::{
    ANGULAR_VELOCITY_COMPONENT, AppExtension, EnvironmentUpdate, ExtensionCheckpoint,
    ExtensionState, SimulationAccess, StateHasher,
};
use gera_core::{
    ContactRecord, EmittedEvent, EntityCheckpoint, EntitySpawn, GeraApp, GeraConfig, GeraError,
    WorldCheckpoint,
};
use gera_ecs::World;
use gera_schema::SceneSpec;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::runtime::ReloadPolicy;
use crate::spec::Fixed;
use crate::trace::ScriptTracer;
use crate::vm::{
    ExecutionContext, Program, ScriptEntity, ScriptError, ScriptEvent, ScriptRunReport,
};

/// Настройки подключения скриптов к GeraApp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UnifiedOptions {
    pub scene: String,
    /// Пустой список — автоматически использовать все *.script.json.
    pub scripts: Vec<String>,
    pub policy: ReloadPolicy,
    /// Использовать XPBD-физику с разрешением столкновений.
    pub xpbd: bool,
}

impl Default for UnifiedOptions {
    fn default() -> Self {
        Self {
            scene: "scene.json".to_owned(),
            scripts: Vec::new(),
            policy: ReloadPolicy::Preserve,
            xpbd: true,
        }
    }
}

#[derive(Clone)]
struct LoadedAppAssets {
    scene: SceneSpec,
    authored: BTreeMap<String, EntityCheckpoint>,
    scripts: BTreeMap<String, Arc<Program>>,
}

type ScriptStates = BTreeMap<String, BTreeMap<String, BTreeMap<String, Fixed>>>;

/// Состояние скриптов для сериализации без потери точности.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SavedScriptData {
    pub epoch: u64,
    /// сущность -> скрипт -> переменная -> Q32.32
    pub state: BTreeMap<String, BTreeMap<String, BTreeMap<String, i64>>>,
    pub incoming: Vec<SavedScriptEvent>,
    pub event_count: u64,
    pub event_hash: u64,
    pub error_count: u64,
    pub last_error: Option<ScriptError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedScriptEvent {
    pub name: String,
    pub source: String,
    pub value: i64,
    pub tick: u64,
}

#[derive(Clone)]
struct AppScriptState {
    vfs: Arc<AssetVfs>,
    loaded: Arc<LoadedAppAssets>,
    epoch: u64,
    state: ScriptStates,
    incoming: Vec<ScriptEvent>,
    event_count: u64,
    event_hash: u64,
    error_count: u64,
    last_error: Option<ScriptError>,
    last_reports: Vec<ScriptRunReport>,
    last_events: Vec<ScriptEvent>,
    last_reloads: Vec<ReloadRecord>,
}

impl ExtensionState for AppScriptState {
    fn checksum(&self) -> u64 {
        let mut h = StateHasher::default();
        h.json(&self.epoch);
        let raw = encode_states(&self.state);
        h.json(&raw);
        for e in &self.incoming {
            h.bytes(e.name.as_bytes());
            h.bytes(e.source.as_bytes());
            h.bytes(&e.value.0.to_le_bytes());
            h.bytes(&e.tick.to_le_bytes());
        }
        h.json(&self.event_count);
        h.json(&self.event_hash);
        h.json(&self.error_count);
        h.json(&self.vfs.generation());
        h.json(&self.vfs.content_hash());
        h.json(&self.vfs.reload_hash());
        for (name, p) in &self.loaded.scripts {
            h.bytes(name.as_bytes());
            h.bytes(p.script_hash().as_bytes());
        }
        h.0
    }
}

fn encode_states(s: &ScriptStates) -> BTreeMap<String, BTreeMap<String, BTreeMap<String, i64>>> {
    s.iter()
        .map(|(e, scripts)| {
            (
                e.clone(),
                scripts
                    .iter()
                    .map(|(n, vars)| {
                        (
                            n.clone(),
                            vars.iter().map(|(k, v)| (k.clone(), v.0)).collect(),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

/// Расширение GeraApp. Все изменения симуляции сохраняются обычным GeraApp::save_checkpoint.
pub struct UnifiedScripts {
    options: UnifiedOptions,
    data: AppScriptState,
    tracer: ScriptTracer,
}

fn read_required(vfs: &AssetVfs, name: &str) -> Result<Vec<u8>, String> {
    vfs.read(name)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ассет '{name}' не найден"))
}

fn read_only_field(f: &str) -> bool {
    f == "contacts" || f.starts_with("input.") || f.starts_with("$physics.")
}

fn authored_app(scene: &SceneSpec, config: GeraConfig) -> Result<GeraApp, String> {
    let mut config = config;
    config.gravity = scene.gravity.unwrap_or([0.0, -9.81, 0.0]);
    gera_scene::spawn_scene_headless_with_config(scene, config)
        .map(|(a, _)| a)
        .map_err(|e| e.to_string())
}

fn load_assets(
    vfs: &AssetVfs,
    options: &UnifiedOptions,
    config: GeraConfig,
    previous: Option<(&LoadedAppAssets, &[gera_assets::AssetChange])>,
) -> Result<LoadedAppAssets, String> {
    let changed =
        |name: &str| -> bool { previous.is_none_or(|(_, c)| c.iter().any(|x| x.name == name)) };
    let (scene, authored) = match previous {
        Some((p, _)) if !changed(&options.scene) => (p.scene.clone(), p.authored.clone()),
        _ => {
            let bytes = read_required(vfs, &options.scene)?;
            let scene = gera_assets::hot_reload::parse_reload_scene(&options.scene, &bytes)?;
            let app = authored_app(&scene, config)?;
            let authored = app
                .entity_states()
                .into_iter()
                .map(|e| (e.name.clone(), e))
                .collect();
            (scene, authored)
        }
    };

    let mut names = options.scripts.clone();
    if names.is_empty() {
        names = vfs
            .versioned_assets()
            .into_iter()
            .filter(|a| a.kind == ReloadKind::Script && a.sha256.is_some())
            .map(|a| a.name)
            .collect();
    }
    names.sort();
    names.dedup();

    let compile = |name: &str| -> Result<Program, String> {
        let p = Program::parse(&read_required(vfs, name)?).map_err(|e| format!("{name}: {e}"))?;
        if let Some(f) = p.capabilities().write.iter().find(|f| read_only_field(f)) {
            return Err(format!(
                "{name}: поле '{f}' доступно скриптам только для чтения"
            ));
        }
        Ok(p)
    };

    let mut scripts = BTreeMap::new();
    let mut internal = BTreeSet::new();
    for name in names {
        let p = match previous {
            Some((p, _)) if !changed(&name) && p.scripts.contains_key(&name) => {
                Arc::clone(&p.scripts[&name])
            }
            _ => Arc::new(compile(&name)?),
        };
        if !internal.insert(p.name().to_owned()) {
            return Err(format!(
                "несколько скриптов имеют одинаковое имя '{}'",
                p.name()
            ));
        }
        scripts.insert(name, p);
    }
    if let Some((_, changes)) = previous {
        for c in changes {
            if c.new_sha256.is_some()
                && c.kind == ReloadKind::Script
                && !scripts.contains_key(&c.name)
            {
                compile(&c.name)?;
            }
        }
    }
    Ok(LoadedAppAssets {
        scene,
        authored,
        scripts,
    })
}

fn spawn_from(e: &EntityCheckpoint) -> EntitySpawn {
    EntitySpawn {
        name: e.name.clone(),
        tags: e.tags.clone(),
        transform: e.transform,
        local_aabb: e.local_aabb,
        velocity: e.velocity,
        dynamic: e.dynamic,
        gravity_scale: e.gravity_scale,
        mesh: e.mesh.clone(),
        material: e.material.clone(),
        components: e.components.clone(),
    }
}

const AXES: [&str; 3] = ["x", "y", "z"];

fn entity_fields(
    e: &EntityCheckpoint,
    input: &BTreeMap<String, gera_core::InputEvent>,
    contacts: &BTreeMap<String, i64>,
) -> Result<BTreeMap<String, Fixed>, String> {
    let mut f = BTreeMap::new();
    let mut put = |k: String, v: f64| -> Result<(), String> {
        let x = Fixed::from_f64(v)
            .ok_or_else(|| format!("сущность '{}': поле '{k}' вне диапазона Q32.32", e.name))?;
        f.insert(k, x);
        Ok(())
    };
    for (k, v) in &e.components {
        if k == ANGULAR_VELOCITY_COMPONENT {
            continue;
        }
        if let Some(n) = v.as_f64() {
            put(k.clone(), n)?;
        } else if let Some(b) = v.as_bool() {
            put(k.clone(), if b { 1.0 } else { 0.0 })?;
        }
    }
    for (i, axis) in AXES.iter().enumerate() {
        put(
            format!("position.{axis}"),
            f64::from(e.transform.position[i]),
        )?;
        put(
            format!("rotation.{axis}"),
            f64::from(e.transform.rotation_deg[i]),
        )?;
        put(format!("scale.{axis}"), f64::from(e.transform.scale[i]))?;
        put(
            format!("velocity.{axis}"),
            f64::from(e.velocity.unwrap_or([0.0; 3])[i]),
        )?;
        put(format!("impulse.{axis}"), 0.0)?;
    }
    put("despawn".to_owned(), 0.0)?;
    put(
        "contacts".to_owned(),
        *contacts.get(&e.name).unwrap_or(&0) as f64,
    )?;
    for (name, ev) in input {
        put(format!("input.{name}"), if ev.pressed { 1.0 } else { 0.0 })?;
        if let Some(axis) = ev.axis {
            put(format!("input.{name}.x"), f64::from(axis[0]))?;
            put(format!("input.{name}.y"), f64::from(axis[1]))?;
        }
    }
    Ok(f)
}

fn numeric_json(prev: Option<&Value>, v: Fixed) -> Value {
    if prev.is_some_and(Value::is_boolean) {
        Value::Bool(v.0 != 0)
    } else {
        // Сохраняем целочисленное представление, если значение целое.
        let f = v.to_f64();
        if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
            Value::from(f as i64)
        } else {
            serde_json::Number::from_f64(f)
                .map(Value::Number)
                .unwrap_or(Value::Null)
        }
    }
}

fn apply_fields(
    e: &mut EntityCheckpoint,
    before: &BTreeMap<String, Fixed>,
    after: &BTreeMap<String, Fixed>,
) -> bool {
    let mut changed = false;
    let mut impulse = [0.0_f32; 3];
    let mut remove = false;
    for (k, &v) in after {
        if before.get(k) == Some(&v) {
            continue;
        }
        changed = true;
        let f = v.to_f64() as f32;
        let mut handled = false;
        for (i, axis) in AXES.iter().enumerate() {
            if let Some((prefix, a)) = k.split_once('.')
                && a == *axis
            {
                match prefix {
                    "position" => e.transform.position[i] = f,
                    "rotation" => e.transform.rotation_deg[i] = f,
                    "scale" => e.transform.scale[i] = f,
                    "velocity" => {
                        let mut vel = e.velocity.unwrap_or([0.0; 3]);
                        vel[i] = f;
                        e.velocity = Some(vel);
                    }
                    "impulse" => impulse[i] = f,
                    _ => continue,
                }
                handled = true;
                break;
            }
        }
        if handled {
            continue;
        }
        if k == "despawn" {
            remove = v.0 != 0;
            continue;
        }
        if read_only_field(k) {
            continue;
        }
        let value = numeric_json(e.components.get(k), v);
        e.components.insert(k.clone(), value);
    }
    if impulse != [0.0; 3] {
        let mut vel = e.velocity.unwrap_or([0.0; 3]);
        for (i, x) in impulse.iter().enumerate() {
            vel[i] += x;
        }
        e.velocity = Some(vel);
    }
    let _ = changed;
    remove
}

fn merge_field<T: Clone + PartialEq>(current: &mut T, old: &T, new: &T) {
    if old != new {
        *current = new.clone();
    }
}

fn merge_entity(
    current: &EntityCheckpoint,
    old: &EntityCheckpoint,
    new: &EntityCheckpoint,
) -> EntityCheckpoint {
    let mut e = current.clone();
    for i in 0..3 {
        merge_field(
            &mut e.transform.position[i],
            &old.transform.position[i],
            &new.transform.position[i],
        );
        merge_field(
            &mut e.transform.rotation_deg[i],
            &old.transform.rotation_deg[i],
            &new.transform.rotation_deg[i],
        );
        merge_field(
            &mut e.transform.scale[i],
            &old.transform.scale[i],
            &new.transform.scale[i],
        );
    }
    merge_field(&mut e.tags, &old.tags, &new.tags);
    merge_field(&mut e.local_aabb, &old.local_aabb, &new.local_aabb);
    merge_field(&mut e.velocity, &old.velocity, &new.velocity);
    merge_field(&mut e.dynamic, &old.dynamic, &new.dynamic);
    merge_field(&mut e.gravity_scale, &old.gravity_scale, &new.gravity_scale);
    merge_field(&mut e.mesh, &old.mesh, &new.mesh);
    merge_field(&mut e.material, &old.material, &new.material);
    let keys: BTreeSet<&String> = old.components.keys().chain(new.components.keys()).collect();
    for k in keys {
        if old.components.get(k) != new.components.get(k) {
            match new.components.get(k) {
                Some(v) => {
                    e.components.insert(k.clone(), v.clone());
                }
                None => {
                    e.components.remove(k);
                }
            }
        }
    }
    e
}

enum StagedReload {
    Reset(Box<WorldCheckpoint>),
    Preserve {
        remove: Vec<gera_core::EntityId>,
        update: Vec<EntityCheckpoint>,
        add: Vec<EntitySpawn>,
        env: Option<Box<EnvironmentUpdate>>,
        state: ScriptStates,
    },
}

fn stage_reload(
    ctx: &dyn SimulationAccess,
    data: &AppScriptState,
    next: &LoadedAppAssets,
    changes: &[gera_assets::AssetChange],
    options: &UnifiedOptions,
) -> Result<StagedReload, String> {
    let scene_changed = changes.iter().any(|c| c.name == options.scene);
    if options.policy == ReloadPolicy::Reset {
        let app = authored_app(&next.scene, ctx.config())?;
        return Ok(StagedReload::Reset(Box::new(app.save_checkpoint())));
    }
    let old = &data.loaded;
    let mut remove = Vec::new();
    let mut update = Vec::new();
    let mut add = Vec::new();
    let mut state = data.state.clone();
    let mut env = None;

    if scene_changed {
        let current: BTreeMap<String, EntityCheckpoint> = ctx
            .entities()
            .into_iter()
            .map(|e| (e.name.clone(), e))
            .collect();
        for name in old.authored.keys() {
            if !next.authored.contains_key(name) {
                if let Some(e) = current.get(name) {
                    remove.push(e.id);
                }
                state.remove(name);
            }
        }
        for (name, new) in &next.authored {
            match (old.authored.get(name), current.get(name)) {
                (Some(before), Some(cur)) => {
                    let merged = merge_entity(cur, before, new);
                    if merged != *cur {
                        update.push(merged);
                    }
                }
                (Some(_), None) => {
                    // Сущность удалена самой симуляцией; не возвращаем её.
                }
                (None, Some(_)) => {
                    return Err(format!(
                        "новая сущность сцены '{name}' конфликтует с существующей сущностью"
                    ));
                }
                (None, None) => add.push(spawn_from(new)),
            }
        }
        let fresh = authored_app(&next.scene, ctx.config())?;
        let cp = fresh.save_checkpoint();
        let old_app = authored_app(&old.scene, ctx.config())?;
        let old_cp = old_app.save_checkpoint();
        env = Some(Box::new(EnvironmentUpdate {
            gravity: (old.scene.gravity != next.scene.gravity).then_some(cp.gravity),
            cameras: (old_cp.cameras != cp.cameras).then_some(cp.cameras),
            lights: (old_cp.lights != cp.lights).then_some(cp.lights),
            mechanics: (old.scene.mechanics != next.scene.mechanics).then_some(cp.mechanics),
            audio: (old.scene.audio != next.scene.audio).then_some(cp.audio_scene),
        }));
    }

    for (asset, p) in &next.scripts {
        let unchanged = old
            .scripts
            .get(asset)
            .is_some_and(|o| o.script_hash() == p.script_hash());
        if !unchanged {
            for scripts in state.values_mut() {
                if let Some(prev) = scripts.get_mut(p.name()) {
                    *prev = p.migrated_values(prev);
                }
            }
        }
    }
    let active: BTreeSet<&str> = next.scripts.values().map(|p| p.name()).collect();
    for old_p in old.scripts.values() {
        if !active.contains(old_p.name()) {
            for scripts in state.values_mut() {
                scripts.remove(old_p.name());
            }
        }
    }
    Ok(StagedReload::Preserve {
        remove,
        update,
        add,
        env,
        state,
    })
}

fn commit_reload(
    ctx: &mut dyn SimulationAccess,
    data: &mut AppScriptState,
    staged: StagedReload,
    tick: u64,
) {
    match staged {
        StagedReload::Reset(cp) => {
            ctx.reset_world(&cp);
            data.state.clear();
            data.incoming.clear();
            data.epoch = tick;
            data.event_count = 0;
            data.event_hash = StateHasher::default().0;
        }
        StagedReload::Preserve {
            remove,
            update,
            add,
            env,
            state,
        } => {
            for id in remove {
                let _ = ctx.despawn(id);
            }
            for e in update {
                let _ = ctx.update_entity(e);
            }
            for s in add {
                let _ = ctx.spawn(s);
            }
            if let Some(env) = env {
                ctx.set_environment(*env);
            }
            data.state = state;
        }
    }
}

impl UnifiedScripts {
    pub fn new(
        mut vfs: AssetVfs,
        options: UnifiedOptions,
        config: GeraConfig,
    ) -> Result<Self, String> {
        vfs.enable_hot_reload().map_err(|e| e.to_string())?;
        vfs.enable_reload_recording();
        let loaded = load_assets(&vfs, &options, config, None)?;
        Ok(Self {
            options,
            data: AppScriptState {
                vfs: Arc::new(vfs),
                loaded: Arc::new(loaded),
                epoch: 0,
                state: BTreeMap::new(),
                incoming: Vec::new(),
                event_count: 0,
                event_hash: StateHasher::default().0,
                error_count: 0,
                last_error: None,
                last_reports: Vec::new(),
                last_events: Vec::new(),
                last_reloads: Vec::new(),
            },
            tracer: ScriptTracer {
                capacity: 2048,
                ..ScriptTracer::default()
            },
        })
    }

    /// Создать GeraApp из сцены VFS и подключить к нему скрипты.
    pub fn create_app(
        vfs: AssetVfs,
        options: UnifiedOptions,
        config: GeraConfig,
    ) -> Result<GeraApp, String> {
        let ext = Self::new(vfs, options, config)?;
        let mut app = authored_app(&ext.data.loaded.scene, config)?;
        app.attach_extension(Box::new(ext))
            .map_err(|e| e.to_string())?;
        Ok(app)
    }

    /// Создать приложение на основе существующего мира GeraApp.
    pub fn attach(app: &mut GeraApp, vfs: AssetVfs, options: UnifiedOptions) -> Result<(), String> {
        let ext = Self::new(vfs, options, *app.config())?;
        app.attach_extension(Box::new(ext))
            .map_err(|e| e.to_string())
    }

    pub fn get(app: &GeraApp) -> Result<&Self, String> {
        app.extension::<Self>()
            .ok_or_else(|| "к GeraApp не подключены скрипты".to_owned())
    }
    pub fn get_mut(app: &mut GeraApp) -> Result<&mut Self, String> {
        app.extension_mut::<Self>()
            .ok_or_else(|| "к GeraApp не подключены скрипты".to_owned())
    }

    pub fn options(&self) -> &UnifiedOptions {
        &self.options
    }
    pub fn vfs(&self) -> &AssetVfs {
        &self.data.vfs
    }
    pub fn vfs_mut(&mut self) -> &mut AssetVfs {
        Arc::make_mut(&mut self.data.vfs)
    }
    pub fn scene(&self) -> &SceneSpec {
        &self.data.loaded.scene
    }
    pub fn tracer(&self) -> &ScriptTracer {
        &self.tracer
    }
    pub fn tracer_mut(&mut self) -> &mut ScriptTracer {
        &mut self.tracer
    }
    pub fn last_reports(&self) -> &[ScriptRunReport] {
        &self.data.last_reports
    }
    pub fn last_events(&self) -> &[ScriptEvent] {
        &self.data.last_events
    }
    pub fn last_reloads(&self) -> &[ReloadRecord] {
        &self.data.last_reloads
    }
    pub fn last_error(&self) -> Option<&ScriptError> {
        self.data.last_error.as_ref()
    }
    pub fn error_count(&self) -> u64 {
        self.data.error_count
    }
    pub fn event_count(&self) -> u64 {
        self.data.event_count
    }

    pub fn queue(&mut self, tx: ReloadTransaction) -> Result<u64, String> {
        self.vfs_mut()
            .queue_transaction(tx)
            .map_err(|e| e.to_string())
    }

    pub fn set_asset(
        &mut self,
        tick: u64,
        name: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<u64, String> {
        let name = name.into();
        let kind = ReloadKind::infer(&name);
        self.vfs_mut()
            .queue_reload(
                tick,
                format!("set:{name}"),
                ReloadChange::Set { name, kind, bytes },
            )
            .map_err(|e| e.to_string())
    }

    /// Отправить внешнее событие скриптам на следующем тике.
    pub fn send_event(&mut self, tick: u64, name: impl Into<String>, value: Fixed) {
        self.data.incoming.push(ScriptEvent {
            name: name.into(),
            source: "$host".to_owned(),
            value,
            tick,
        });
    }

    pub fn script_states(&self) -> &ScriptStates {
        &self.data.state
    }

    pub fn programs(&self) -> BTreeMap<String, String> {
        self.data
            .loaded
            .scripts
            .iter()
            .map(|(k, p)| (k.clone(), p.script_hash().to_owned()))
            .collect()
    }

    /// Все проверки хэша узлов: существует ли узел в активных скриптах.
    pub fn has_node(&self, node: &str) -> bool {
        self.data
            .loaded
            .scripts
            .values()
            .any(|p| p.has_source(node))
    }

    fn run_scripts(&mut self, ctx: &mut dyn SimulationAccess) -> Result<(), Box<ScriptError>> {
        let tick = ctx.clock().tick;
        let sim_tick = tick.saturating_sub(self.data.epoch);
        let entities = ctx.entities();
        let inputs = ctx.active_inputs();
        let mut contacts: BTreeMap<String, i64> = BTreeMap::new();
        for c in ctx.contacts() {
            *contacts.entry(c.name_a).or_default() += 1;
            *contacts.entry(c.name_b).or_default() += 1;
        }
        let mut bridge = World::new();
        let mut initial = Vec::with_capacity(entities.len());
        let mut handles = Vec::with_capacity(entities.len());
        for e in &entities {
            let fields = entity_fields(e, &inputs, &contacts).map_err(|message| {
                Box::new(ScriptError {
                    code: "overflow".to_owned(),
                    script: "$host".to_owned(),
                    node: "$".to_owned(),
                    message,
                    hint: "уменьшите числовые значения сущности".to_owned(),
                    entity: Some(e.name.clone()),
                    tick: Some(tick),
                    pc: None,
                })
            })?;
            let h = bridge.spawn();
            bridge.insert(
                h,
                ScriptEntity {
                    name: e.name.clone(),
                    fields: fields.clone(),
                    state: self.data.state.get(&e.name).cloned().unwrap_or_default(),
                },
            );
            for t in &e.tags {
                bridge.add_tag(h, t.clone());
            }
            handles.push(h);
            initial.push(fields);
        }

        let mut outgoing = Vec::new();
        let mut reports = Vec::new();
        let seed = ctx.config().seed;
        let incoming = &self.data.incoming;
        let scripts = &self.data.loaded.scripts;
        let tracer = &mut self.tracer;
        let mut failure = None;
        crate::trace::capture(tracer, || {
            let start = crate::trace::with_seq();
            for p in scripts.values() {
                let ex = ExecutionContext {
                    tick: sim_tick,
                    seed,
                    incoming,
                };
                match p.execute(&mut bridge, &ex, &mut outgoing) {
                    Ok(r) => reports.push(r),
                    Err(e) => {
                        failure = Some(*e);
                        crate::trace::mark_rollback(start);
                        break;
                    }
                }
            }
        });
        if let Some(e) = failure {
            return Err(Box::new(e));
        }

        let mut state: ScriptStates = BTreeMap::new();
        for ((mut e, h), before) in entities.into_iter().zip(handles).zip(initial) {
            let Some(s) = bridge.get::<ScriptEntity>(h) else {
                continue;
            };
            let remove = apply_fields(&mut e, &before, &s.fields);
            if remove {
                let _ = ctx.despawn(e.id);
                continue;
            }
            if s.fields != before {
                let _ = ctx.update_entity(e);
            }
            if !s.state.is_empty() {
                state.insert(s.name.clone(), s.state.clone());
            }
        }
        self.data.state = state;
        let mut h = StateHasher(self.data.event_hash);
        for e in &outgoing {
            h.bytes(e.name.as_bytes());
            h.bytes(e.source.as_bytes());
            h.bytes(&e.value.0.to_le_bytes());
            h.bytes(&tick.to_le_bytes());
            ctx.emit(EmittedEvent {
                tick,
                name: e.name.clone(),
                payload: Some(serde_json::json!({
                    "source": e.source,
                    "value": e.value.to_f64(),
                })),
            });
        }
        self.data.event_hash = h.0;
        self.data.event_count += outgoing.len() as u64;
        self.data.incoming = outgoing.clone();
        self.data.last_events = outgoing;
        self.data.last_reports = reports;
        Ok(())
    }
}

impl AppExtension for UnifiedScripts {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn before_physics(&mut self, ctx: &mut dyn SimulationAccess) {
        let tick = ctx.clock().tick;
        let data = &mut self.data;
        let options = &self.options;
        let mut vfs = std::mem::take(&mut data.vfs);
        let result = Arc::make_mut(&mut vfs).apply_reloads(tick, |candidate, changes| {
            let next = load_assets(
                candidate,
                options,
                ctx.config(),
                Some((data.loaded.as_ref(), changes)),
            )?;
            let staged = stage_reload(&*ctx, data, &next, changes, options)?;
            commit_reload(&mut *ctx, data, staged, tick);
            data.loaded = Arc::new(next);
            Ok(())
        });
        data.vfs = vfs;
        match result {
            Ok(records) => data.last_reloads = records,
            Err(e) => {
                data.error_count += 1;
                data.last_error = Some(ScriptError {
                    code: "reload".to_owned(),
                    script: "$host".to_owned(),
                    node: "$".to_owned(),
                    message: e.to_string(),
                    hint: "проверьте очередь hot-reload".to_owned(),
                    entity: None,
                    tick: Some(tick),
                    pc: None,
                });
            }
        }

        if self.data.loaded.scripts.is_empty() {
            self.data.incoming.clear();
            self.data.last_events.clear();
            self.data.last_reports.clear();
            return;
        }
        if let Err(e) = self.run_scripts(ctx) {
            let mut e = *e;
            e.tick = Some(tick);
            self.data.error_count += 1;
            self.data.last_error = Some(e);
            self.data.incoming.clear();
            self.data.last_events.clear();
            self.data.last_reports.clear();
        }
    }

    fn after_physics(&mut self, _ctx: &mut dyn SimulationAccess, contacts: &[ContactRecord]) {
        let tick = _ctx.clock().tick;
        for c in contacts.iter().take(crate::vm::MAX_EVENTS_PER_TICK) {
            for (source, _) in [(&c.name_a, ()), (&c.name_b, ())] {
                self.data.incoming.push(ScriptEvent {
                    name: "physics.contact".to_owned(),
                    source: source.clone(),
                    value: Fixed::from_f64(f64::from(c.penetration)).unwrap_or(Fixed::ZERO),
                    tick,
                });
            }
        }
    }

    fn xpbd(&self) -> bool {
        self.options.xpbd
    }

    fn checkpoint(&self) -> ExtensionCheckpoint {
        ExtensionCheckpoint::new(self.data.clone(), self.options.xpbd)
    }

    fn changes_for_tick(&self, tick: u64) -> Result<Vec<serde_json::Value>, GeraError> {
        let mut out = Vec::new();
        for tx in self.data.vfs.recorded_reloads() {
            if tx.tick == tick {
                let saved = gera_assets::hot_reload::SavedReloadTransaction::from(tx.as_ref());
                out.push(
                    serde_json::to_value(saved).map_err(|e| GeraError::Unified(e.to_string()))?,
                );
            }
        }
        Ok(out)
    }

    fn apply_changes(&mut self, tick: u64, changes: &[serde_json::Value]) -> Result<(), GeraError> {
        for c in changes {
            let saved: gera_assets::hot_reload::SavedReloadTransaction =
                serde_json::from_value(c.clone()).map_err(|e| GeraError::Unified(e.to_string()))?;
            if saved.tick != tick {
                return Err(GeraError::Unified(
                    "сетевое изменение ассета относится к другому тику".to_owned(),
                ));
            }
            self.queue(ReloadTransaction::from(saved))
                .map_err(GeraError::Unified)?;
        }
        Ok(())
    }

    fn timeline(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        Some(Arc::new(self.data.vfs.recorded_reloads()))
    }

    fn carry_timeline(
        &mut self,
        later: Arc<dyn Any + Send + Sync>,
        current_tick: u64,
    ) -> Result<(), GeraError> {
        let Some(later) = later.downcast_ref::<Vec<Arc<ReloadTransaction>>>() else {
            return Err(GeraError::Unified("несовместимая линия времени".into()));
        };
        if later.len() > self.data.vfs.recorded_reload_count() {
            Arc::make_mut(&mut self.data.vfs)
                .carry_later_reloads(later, current_tick)
                .map_err(|e| GeraError::Unified(e.to_string()))?;
        }
        Ok(())
    }

    fn restore(&mut self, checkpoint: &ExtensionCheckpoint) -> Result<(), GeraError> {
        let saved = checkpoint
            .get::<AppScriptState>()
            .ok_or_else(|| GeraError::Unified("несовместимая контрольная точка скриптов".into()))?;
        self.data = saved.clone();
        self.options.xpbd = checkpoint.xpbd;
        Ok(())
    }
}

/// Самодостаточная файловая контрольная точка единого рантайма.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedSave {
    pub format: String,
    pub options: UnifiedOptions,
    pub config: GeraConfig,
    pub clock: gera_core::FixedClock,
    pub gravity: [f32; 3],
    pub next_entity_id: u64,
    pub entities: Vec<EntityCheckpoint>,
    pub cameras: Vec<gera_core::CameraSnapshot>,
    pub lights: Vec<gera_core::LightSnapshot>,
    pub mechanics: Vec<gera_schema::MechanicSpec>,
    pub pending_inputs: Vec<gera_core::InputEvent>,
    pub active_inputs: BTreeMap<String, gera_core::InputEvent>,
    pub input_log: Vec<gera_core::InputEvent>,
    pub emitted_events: Vec<EmittedEvent>,
    pub audio_scene: Option<gera_schema::AudioSpec>,
    pub contacts: Vec<ContactRecord>,
    pub vfs: gera_assets::hot_reload::SavedVfs,
    pub scripts: SavedScriptData,
    /// Seed и позиция генератора случайных чисел мира.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rng: Option<[u64; 2]>,
}

pub const UNIFIED_SAVE_FORMAT: &str = "gera-unified-save-1";

impl UnifiedSave {
    pub fn capture(app: &GeraApp) -> Result<Self, String> {
        let ext = UnifiedScripts::get(app)?;
        let cp = app.save_checkpoint();
        let d = &ext.data;
        Ok(Self {
            format: UNIFIED_SAVE_FORMAT.to_owned(),
            options: ext.options.clone(),
            config: cp.config,
            clock: cp.clock,
            gravity: cp.gravity,
            next_entity_id: cp.next_entity_id,
            entities: cp.entities,
            cameras: cp.cameras,
            lights: cp.lights,
            mechanics: cp.mechanics,
            pending_inputs: cp.pending_inputs,
            active_inputs: cp.active_inputs,
            input_log: cp.input_log,
            emitted_events: cp.emitted_events,
            audio_scene: cp.audio_scene,
            contacts: app.contacts(),
            vfs: d.vfs.save_state().map_err(|e| e.to_string())?,
            rng: Some([cp.rng.seed(), cp.rng.word_pos()]),
            scripts: SavedScriptData {
                epoch: d.epoch,
                state: encode_states(&d.state),
                incoming: d
                    .incoming
                    .iter()
                    .map(|e| SavedScriptEvent {
                        name: e.name.clone(),
                        source: e.source.clone(),
                        value: e.value.0,
                        tick: e.tick,
                    })
                    .collect(),
                event_count: d.event_count,
                event_hash: d.event_hash,
                error_count: d.error_count,
                last_error: d.last_error.clone(),
            },
        })
    }

    pub fn restore(&self) -> Result<GeraApp, String> {
        if self.format != UNIFIED_SAVE_FORMAT {
            return Err(format!("неизвестный формат сохранения '{}'", self.format));
        }
        let vfs = AssetVfs::restore_state(&self.vfs).map_err(|e| e.to_string())?;
        let mut ext = UnifiedScripts::new(vfs, self.options.clone(), self.config)?;
        let s = &self.scripts;
        if s.epoch > self.clock.tick {
            return Err("повреждённое сохранение: epoch больше текущего тика".to_owned());
        }
        ext.data.epoch = s.epoch;
        ext.data.state = s
            .state
            .iter()
            .map(|(e, scripts)| {
                (
                    e.clone(),
                    scripts
                        .iter()
                        .map(|(n, vars)| {
                            (
                                n.clone(),
                                vars.iter().map(|(k, v)| (k.clone(), Fixed(*v))).collect(),
                            )
                        })
                        .collect(),
                )
            })
            .collect();
        ext.data.incoming = s
            .incoming
            .iter()
            .map(|e| ScriptEvent {
                name: e.name.clone(),
                source: e.source.clone(),
                value: Fixed(e.value),
                tick: e.tick,
            })
            .collect();
        ext.data.event_count = s.event_count;
        ext.data.event_hash = s.event_hash;
        ext.data.error_count = s.error_count;
        ext.data.last_error = s.last_error.clone();

        let mut app = authored_app(&ext.data.loaded.scene, self.config)?;
        app.configure_audio(self.audio_scene.as_ref());
        app.attach_extension(Box::new(ext))
            .map_err(|e| e.to_string())?;
        let mut cp = app.save_checkpoint();
        cp.config = self.config;
        cp.clock = self.clock;
        cp.gravity = self.gravity;
        cp.next_entity_id = self.next_entity_id;
        cp.entities = self.entities.clone();
        cp.cameras = self.cameras.clone();
        cp.lights = self.lights.clone();
        cp.mechanics = self.mechanics.clone();
        cp.pending_inputs = self.pending_inputs.clone();
        cp.active_inputs = self.active_inputs.clone();
        cp.input_log = self.input_log.clone();
        cp.emitted_events = self.emitted_events.clone();
        cp.xpbd_contacts = Some(self.contacts.clone());
        if let Some([seed, words]) = self.rng {
            cp.rng = gera_core::WorldRng::restore(seed, words);
        }

        let mut names = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for e in &cp.entities {
            if e.name.trim().is_empty() || !names.insert(&e.name) || !ids.insert(e.id) {
                return Err(format!("повреждённое сохранение: сущность '{}'", e.name));
            }
            if e.id.0 >= cp.next_entity_id {
                return Err("повреждённое сохранение: next_entity_id".to_owned());
            }
        }
        app.restore_checkpoint(&cp).map_err(|e| e.to_string())?;
        Ok(app)
    }
}
