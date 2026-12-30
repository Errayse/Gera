use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::selector::{Selector, is_valid_ident};
use crate::types::{
    ActionSpec, CameraTarget, EntitySpec, LightKind, MeshSpec, NetAuthority, NetSyncField,
    ProjectSpec, SceneSpec, TestAssertSpec, TestSpec, TriggerSpec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

/// Structured diagnostic designed for zero-guesswork AI agent recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub path: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationReport {
    pub valid: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl ValidationReport {
    fn from_diagnostics(diagnostics: Vec<Diagnostic>) -> Self {
        let error_count = diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let warning_count = diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count();
        Self {
            valid: error_count == 0,
            error_count,
            warning_count,
            diagnostics,
        }
    }
}

fn push_err(
    diags: &mut Vec<Diagnostic>,
    code: &str,
    path: impl Into<String>,
    message: impl Into<String>,
    hint: Option<&str>,
) {
    diags.push(Diagnostic {
        code: code.to_owned(),
        severity: Severity::Error,
        path: path.into(),
        message: message.into(),
        hint: hint.map(str::to_owned),
    });
}

fn push_warn(
    diags: &mut Vec<Diagnostic>,
    code: &str,
    path: impl Into<String>,
    message: impl Into<String>,
    hint: Option<&str>,
) {
    diags.push(Diagnostic {
        code: code.to_owned(),
        severity: Severity::Warning,
        path: path.into(),
        message: message.into(),
        hint: hint.map(str::to_owned),
    });
}

/// Statically validate a ProjectSpec.
pub fn validate_project(project: &ProjectSpec) -> ValidationReport {
    let mut diags = Vec::new();

    if project.name.trim().is_empty() {
        push_err(
            &mut diags,
            "E_EMPTY_PROJECT_NAME",
            "name",
            "project name must not be empty",
            Some("Set a non-empty project name, e.g. \"arena_demo\"."),
        );
    }

    if project.entry_scene.trim().is_empty() {
        push_err(
            &mut diags,
            "E_EMPTY_ENTRY_SCENE",
            "entry_scene",
            "entry_scene path must not be empty",
            Some("Point entry_scene to a scene file, e.g. \"scenes/main.scene.json\"."),
        );
    }

    if project.deterministic.fixed_hz == 0 || project.deterministic.fixed_hz > 1000 {
        push_err(
            &mut diags,
            "E_INVALID_FIXED_HZ",
            "deterministic.fixed_hz",
            format!(
                "fixed_hz {} is out of valid range 1..=1000",
                project.deterministic.fixed_hz
            ),
            Some("Use a standard simulation rate such as 60 or 120."),
        );
    }

    if let Some(net) = &project.net {
        if net.tick_rate_hz == 0 || net.tick_rate_hz > 240 {
            push_err(
                &mut diags,
                "E_INVALID_NET_CONFIG",
                "net.tick_rate_hz",
                format!(
                    "network tick_rate_hz {} must be in 1..=240",
                    net.tick_rate_hz
                ),
                Some("Use 20, 30, or 60 Hz for network replication."),
            );
        }
        if net.max_players == 0 {
            push_err(
                &mut diags,
                "E_INVALID_NET_CONFIG",
                "net.max_players",
                "max_players must be at least 1",
                Some("Set max_players to 1..=64."),
            );
        }
    }

    ValidationReport::from_diagnostics(diags)
}

/// Statically validate a SceneSpec.
pub fn validate_scene(scene: &SceneSpec) -> ValidationReport {
    let mut diags = Vec::new();

    if scene.name.trim().is_empty() {
        push_err(
            &mut diags,
            "E_EMPTY_SCENE_NAME",
            "name",
            "scene name must not be empty",
            Some("Provide a descriptive scene name, e.g. \"arena_01\"."),
        );
    }

    let mut entity_names: HashSet<&str> = HashSet::new();
    let mut place_edges: HashMap<&str, &str> = HashMap::new();

    for (idx, entity) in scene.entities.iter().enumerate() {
        let base = format!("entities[{idx}]");
        if !is_valid_ident(&entity.name) {
            push_err(
                &mut diags,
                "E_INVALID_ENTITY_NAME",
                format!("{base}.name"),
                format!(
                    "invalid entity name '{}': must match [A-Za-z0-9_-]+",
                    entity.name
                ),
                Some(
                    "Use ASCII letters, digits, '_' or '-' without leading '@', e.g. \"player_1\".",
                ),
            );
        } else if !entity_names.insert(entity.name.as_str()) {
            push_err(
                &mut diags,
                "E_DUPLICATE_ENTITY_NAME",
                format!("{base}.name"),
                format!("duplicate entity name '@{}'", entity.name),
                Some(
                    "Every entity name in a scene must be unique so @name selectors are unambiguous.",
                ),
            );
        }

        for (t_idx, tag) in entity.tags.iter().enumerate() {
            if !is_valid_ident(tag) {
                push_err(
                    &mut diags,
                    "E_INVALID_TAG",
                    format!("{base}.tags[{t_idx}]"),
                    format!("invalid tag '{tag}': must match [A-Za-z0-9_-]+"),
                    Some("Use simple ASCII identifiers for tags, e.g. \"enemy\" or \"pickup\"."),
                );
            }
        }
    }

    for (idx, entity) in scene.entities.iter().enumerate() {
        let base = format!("entities[{idx}]");
        validate_entity_details(entity, &base, &entity_names, &mut place_edges, &mut diags);
    }

    detect_place_cycles(&place_edges, &mut diags);

    let mut light_names = HashSet::new();
    for (idx, light) in scene.lights.iter().enumerate() {
        let base = format!("lights[{idx}]");
        if !light_names.insert(light.name.as_str()) {
            push_err(
                &mut diags,
                "E_DUPLICATE_LIGHT_NAME",
                format!("{base}.name"),
                format!("duplicate light name '{}'", light.name),
                Some("Give each light a unique name."),
            );
        }
        if !light.intensity.is_finite() || light.intensity < 0.0 {
            push_err(
                &mut diags,
                "E_INVALID_LIGHT",
                format!("{base}.intensity"),
                format!(
                    "light intensity {} must be finite and >= 0",
                    light.intensity
                ),
                Some("Use a non-negative finite value (e.g. 10000.0 for directional lux)."),
            );
        }
        match light.kind {
            LightKind::Directional => {
                let valid_dir = light.direction.is_some_and(|d| {
                    d.iter().all(|v| v.is_finite())
                        && (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) > 0.0
                });
                if !valid_dir {
                    push_err(
                        &mut diags,
                        "E_INVALID_LIGHT",
                        format!("{base}.direction"),
                        "directional light requires a non-zero finite direction vector",
                        Some("Set direction, e.g. [-0.5, -1.0, -0.3]."),
                    );
                }
            }
            LightKind::Point | LightKind::Spot => {
                if light.position.is_none() {
                    push_err(
                        &mut diags,
                        "E_INVALID_LIGHT",
                        format!("{base}.position"),
                        "point/spot light requires a position",
                        Some("Set position: [x, y, z]."),
                    );
                }
            }
        }
    }

    let mut camera_names = HashSet::new();
    let mut active_cameras = 0usize;
    for (idx, cam) in scene.cameras.iter().enumerate() {
        let base = format!("cameras[{idx}]");
        if !camera_names.insert(cam.name.as_str()) {
            push_err(
                &mut diags,
                "E_DUPLICATE_CAMERA_NAME",
                format!("{base}.name"),
                format!("duplicate camera name '{}'", cam.name),
                Some("Give each camera a unique name."),
            );
        }
        if !cam.fov_deg.is_finite() || !(1.0..=179.0).contains(&cam.fov_deg) {
            push_err(
                &mut diags,
                "E_INVALID_CAMERA",
                format!("{base}.fov_deg"),
                format!("camera fov_deg {} must be in 1.0..=179.0", cam.fov_deg),
                Some("Use a standard perspective FOV such as 60.0."),
            );
        }
        if let CameraTarget::Entity(sel) = &cam.look_at {
            validate_selector_ref(
                sel,
                &format!("{base}.look_at"),
                Some(&entity_names),
                &mut diags,
            );
        }
        if cam.active {
            active_cameras += 1;
        }
    }
    if active_cameras == 0 {
        push_warn(
            &mut diags,
            "W_NO_ACTIVE_CAMERA",
            "cameras",
            "scene has no active camera",
            Some(
                "Add at least one camera with \"active\": true for rendering and headless previews.",
            ),
        );
    }

    let mut mech_names = HashSet::new();
    for (idx, mech) in scene.mechanics.iter().enumerate() {
        let base = format!("mechanics[{idx}]");
        if !mech_names.insert(mech.name.as_str()) {
            push_err(
                &mut diags,
                "E_DUPLICATE_MECHANIC_NAME",
                format!("{base}.name"),
                format!("duplicate mechanic name '{}'", mech.name),
                Some("Give each mechanic a unique name."),
            );
        }
        if mech.actions.is_empty() {
            push_err(
                &mut diags,
                "E_EMPTY_MECHANIC_ACTIONS",
                format!("{base}.actions"),
                format!("mechanic '{}' has no actions", mech.name),
                Some("Add at least one action or remove the unused mechanic."),
            );
        }

        match &mech.trigger {
            TriggerSpec::OnTick => {}
            TriggerSpec::OnInput { action, selector } => {
                if action.trim().is_empty() {
                    push_err(
                        &mut diags,
                        "E_INVALID_MECHANIC_TRIGGER",
                        format!("{base}.trigger.action"),
                        "on_input trigger requires a non-empty action name",
                        Some("Set an input action name such as \"move_forward\" or \"jump\"."),
                    );
                }
                if let Some(sel) = selector {
                    validate_selector_ref(
                        sel,
                        &format!("{base}.trigger.selector"),
                        Some(&entity_names),
                        &mut diags,
                    );
                }
            }
            TriggerSpec::OnContact { a, b } => {
                validate_selector_ref(
                    a,
                    &format!("{base}.trigger.a"),
                    Some(&entity_names),
                    &mut diags,
                );
                validate_selector_ref(
                    b,
                    &format!("{base}.trigger.b"),
                    Some(&entity_names),
                    &mut diags,
                );
            }
            TriggerSpec::OnNear { a, b, radius } => {
                validate_selector_ref(
                    a,
                    &format!("{base}.trigger.a"),
                    Some(&entity_names),
                    &mut diags,
                );
                validate_selector_ref(
                    b,
                    &format!("{base}.trigger.b"),
                    Some(&entity_names),
                    &mut diags,
                );
                if !radius.is_finite() || *radius <= 0.0 {
                    push_err(
                        &mut diags,
                        "E_INVALID_MECHANIC_TRIGGER",
                        format!("{base}.trigger.radius"),
                        format!("on_near radius {radius} must be finite and > 0"),
                        Some("Set a positive radius in world units, e.g. 2.5."),
                    );
                }
            }
        }

        for (a_idx, act) in mech.actions.iter().enumerate() {
            let act_base = format!("{base}.actions[{a_idx}]");
            match act {
                ActionSpec::Move { target, .. }
                | ActionSpec::ApplyImpulse { target, .. }
                | ActionSpec::Despawn { target } => {
                    validate_selector_ref(
                        target,
                        &format!("{act_base}.target"),
                        Some(&entity_names),
                        &mut diags,
                    );
                }
                ActionSpec::SetComponent {
                    target, component, ..
                } => {
                    validate_selector_ref(
                        target,
                        &format!("{act_base}.target"),
                        Some(&entity_names),
                        &mut diags,
                    );
                    if !is_valid_ident(component) {
                        push_err(
                            &mut diags,
                            "E_INVALID_COMPONENT_NAME",
                            format!("{act_base}.component"),
                            format!("invalid component name '{component}'"),
                            Some("Use an ASCII identifier matching [A-Za-z0-9_-]+."),
                        );
                    }
                }
                ActionSpec::Spawn { entity } => {
                    let mut dummy_edges = HashMap::new();
                    validate_entity_details(
                        entity,
                        &format!("{act_base}.entity"),
                        &entity_names,
                        &mut dummy_edges,
                        &mut diags,
                    );
                }
                ActionSpec::PlaySfx { sfx, at, gain, .. } => {
                    if !is_valid_ident(sfx) {
                        push_err(
                            &mut diags,
                            "E_INVALID_SFX_NAME",
                            format!("{act_base}.sfx"),
                            format!("invalid SFX name '{sfx}'"),
                            Some("Use an ASCII identifier matching [A-Za-z0-9_-]+."),
                        );
                    }
                    if let Some(sel) = at {
                        validate_selector_ref(sel, &format!("{act_base}.at"), None, &mut diags);
                    }
                    if let Some(g) = gain
                        && (!g.is_finite() || *g < 0.0)
                    {
                        push_err(
                            &mut diags,
                            "E_INVALID_SFX_GAIN",
                            format!("{act_base}.gain"),
                            format!("gain {g} must be finite and >= 0"),
                            Some("Use a non-negative linear gain, e.g. 1.0."),
                        );
                    }
                }
                ActionSpec::EmitEvent { name, .. } => {
                    if !is_valid_ident(name) {
                        push_err(
                            &mut diags,
                            "E_INVALID_EVENT_NAME",
                            format!("{act_base}.name"),
                            format!("invalid event name '{name}'"),
                            Some("Use an ASCII identifier matching [A-Za-z0-9_-]+."),
                        );
                    }
                }
            }
        }
    }

    ValidationReport::from_diagnostics(diags)
}

fn validate_entity_details<'a>(
    entity: &'a EntitySpec,
    base: &str,
    entity_names: &HashSet<&str>,
    place_edges: &mut HashMap<&'a str, &'a str>,
    diags: &mut Vec<Diagnostic>,
) {
    if let Some(place) = &entity.place {
        let path = format!("{base}.place.on");
        match Selector::parse(&place.on) {
            Err(err) => {
                push_err(
                    diags,
                    "E_INVALID_SELECTOR",
                    path,
                    format!("invalid placement selector '{}': {err}", place.on),
                    Some("Use an entity reference such as \"@floor\"."),
                );
            }
            Ok(Selector::Name(target_name)) => {
                if target_name == entity.name {
                    push_err(
                        diags,
                        "E_PLACE_SELF_CYCLE",
                        path,
                        format!("entity '@{}' cannot be placed on itself", entity.name),
                        Some("Reference another support entity such as \"@floor\"."),
                    );
                } else if !entity_names.contains(target_name.as_str()) {
                    push_err(
                        diags,
                        "E_PLACE_TARGET_NOT_FOUND",
                        path,
                        format!("placement target '@{target_name}' does not exist in this scene"),
                        Some("Define an entity with that name or fix the typo in place.on."),
                    );
                } else if let Some(target_ref) = place.on.strip_prefix('@') {
                    place_edges.insert(entity.name.as_str(), target_ref);
                }
            }
            Ok(other) => {
                for name in other.referenced_names() {
                    if !entity_names.contains(name) {
                        push_err(
                            diags,
                            "E_PLACE_TARGET_NOT_FOUND",
                            path.clone(),
                            format!("placement selector references unknown entity '@{name}'"),
                            Some("Ensure every @name referenced in place.on exists in entities."),
                        );
                    }
                }
            }
        }
    }

    if let Some(mesh) = &entity.mesh {
        validate_mesh(mesh, &format!("{base}.mesh"), diags);
    }

    if let Some(net) = &entity.net {
        let net_path = format!("{base}.net");
        match net.authority {
            NetAuthority::LocalOnly if !net.sync.is_empty() => {
                push_err(
                    diags,
                    "E_INVALID_NET_CONFIG",
                    format!("{net_path}.sync"),
                    "local_only entity must not declare synced fields",
                    Some(
                        "Either clear sync: [] or change authority to \"server\" or \"client_predicted\".",
                    ),
                );
            }
            NetAuthority::Server | NetAuthority::ClientPredicted if net.sync.is_empty() => {
                push_err(
                    diags,
                    "E_INVALID_NET_CONFIG",
                    format!("{net_path}.sync"),
                    "replicated entity must declare at least one field in sync",
                    Some("Add fields to sync, e.g. [\"transform\", \"state\"]."),
                );
            }
            _ => {}
        }

        if let Some(hz) = net.tick_rate_hz
            && (hz == 0 || hz > 240)
        {
            push_err(
                diags,
                "E_INVALID_NET_CONFIG",
                format!("{net_path}.tick_rate_hz"),
                format!("entity net tick_rate_hz {hz} must be in 1..=240"),
                Some("Omit tick_rate_hz to inherit project default, or set 10..=60."),
            );
        }

        for (s_idx, field) in net.sync.iter().enumerate() {
            if let NetSyncField::Custom(name) = field
                && !is_valid_ident(name)
            {
                push_err(
                    diags,
                    "E_INVALID_NET_CONFIG",
                    format!("{net_path}.sync[{s_idx}]"),
                    format!("invalid custom sync field name '{name}'"),
                    Some("Use an ASCII identifier matching [A-Za-z0-9_-]+."),
                );
            }
        }
    }
}

fn validate_mesh(mesh: &MeshSpec, path: &str, diags: &mut Vec<Diagnostic>) {
    match mesh {
        MeshSpec::Box { size } => {
            if !size.iter().all(|v| v.is_finite() && *v > 0.0) {
                push_err(
                    diags,
                    "E_INVALID_MESH_PARAM",
                    format!("{path}.size"),
                    "box size dimensions must all be finite and > 0",
                    Some("Provide positive [x, y, z] extents, e.g. [1.0, 1.0, 1.0]."),
                );
            }
        }
        MeshSpec::Sphere { radius } => {
            if !radius.is_finite() || *radius <= 0.0 {
                push_err(
                    diags,
                    "E_INVALID_MESH_PARAM",
                    format!("{path}.radius"),
                    "sphere radius must be finite and > 0",
                    Some("Provide a positive radius, e.g. 0.5."),
                );
            }
        }
        MeshSpec::Cylinder { radius, height } => {
            if !radius.is_finite() || *radius <= 0.0 || !height.is_finite() || *height <= 0.0 {
                push_err(
                    diags,
                    "E_INVALID_MESH_PARAM",
                    path,
                    "cylinder radius and height must be finite and > 0",
                    Some("Provide positive radius and height."),
                );
            }
        }
        MeshSpec::Capsule { radius, length } => {
            if !radius.is_finite() || *radius <= 0.0 || !length.is_finite() || *length <= 0.0 {
                push_err(
                    diags,
                    "E_INVALID_MESH_PARAM",
                    path,
                    "capsule radius and length must be finite and > 0",
                    Some("Provide positive radius and length."),
                );
            }
        }
        MeshSpec::Plane { size } => {
            if !size.iter().all(|v| v.is_finite() && *v > 0.0) {
                push_err(
                    diags,
                    "E_INVALID_MESH_PARAM",
                    format!("{path}.size"),
                    "plane size dimensions must both be finite and > 0",
                    Some("Provide positive [width, depth], e.g. [20.0, 20.0]."),
                );
            }
        }
        MeshSpec::Sculta {
            asset,
            script,
            params,
            lod,
            options,
        } => {
            let has_script = script.as_deref().is_some_and(|s| !s.trim().is_empty());
            let _ = options;
            let valid_uri = (has_script && asset.is_empty())
                || asset
                    .strip_prefix("sculta:")
                    .is_some_and(|rest| !rest.trim().is_empty() && !rest.contains(".."));
            if !valid_uri {
                push_err(
                    diags,
                    "E_INVALID_SCULTA_REF",
                    format!("{path}.asset"),
                    format!("invalid Sculta asset URI '{asset}'"),
                    Some(
                        "Use a relative 'sculta:<path>' URI without '..', e.g. \"sculta:assets/hero.sculta\".",
                    ),
                );
            }
            for (k, v) in params {
                if !is_valid_ident(k) || !v.is_finite() {
                    push_err(
                        diags,
                        "E_INVALID_SCULTA_PARAM",
                        format!("{path}.params.{k}"),
                        format!("invalid Sculta parameter '{k}' = {v}"),
                        Some("Use ASCII parameter names and finite numeric values."),
                    );
                }
            }
            if let Some(level) = lod
                && *level > 4
            {
                push_err(
                    diags,
                    "E_INVALID_SCULTA_PARAM",
                    format!("{path}.lod"),
                    format!("Sculta LOD level {level} exceeds maximum 4"),
                    Some("Use LOD 0..=4 (0 = highest detail)."),
                );
            }
        }
        MeshSpec::Gltf { path: gltf_path } => {
            if gltf_path.trim().is_empty() {
                push_err(
                    diags,
                    "E_INVALID_MESH_PARAM",
                    format!("{path}.path"),
                    "glTF asset path must not be empty",
                    Some("Provide a relative path to a .glb/.gltf file."),
                );
            }
        }
    }
}

fn detect_place_cycles(edges: &HashMap<&str, &str>, diags: &mut Vec<Diagnostic>) {
    let mut reported: HashSet<&str> = HashSet::new();
    for &start in edges.keys() {
        if reported.contains(start) {
            continue;
        }
        let mut visited: Vec<&str> = Vec::new();
        let mut curr = start;
        while let Some(&next) = edges.get(curr) {
            visited.push(curr);
            if let Some(cycle_pos) = visited.iter().position(|&n| n == next) {
                let cycle_nodes = &visited[cycle_pos..];
                for &node in cycle_nodes {
                    reported.insert(node);
                }
                let chain = cycle_nodes
                    .iter()
                    .map(|n| format!("@{n}"))
                    .collect::<Vec<_>>()
                    .join(" -> ");
                push_err(
                    diags,
                    "E_PLACE_CYCLE",
                    "entities",
                    format!("cyclic relational placement detected: {chain} -> @{next}"),
                    Some(
                        "Break the cycle so at least one entity uses an explicit transform instead of place.on.",
                    ),
                );
                break;
            }
            curr = next;
        }
    }
}

fn validate_selector_ref(
    raw: &str,
    path: &str,
    known_entities: Option<&HashSet<&str>>,
    diags: &mut Vec<Diagnostic>,
) {
    match Selector::parse(raw) {
        Err(err) => {
            push_err(
                diags,
                "E_INVALID_SELECTOR",
                path,
                format!("invalid selector '{raw}': {err}"),
                Some("Valid forms: @name, tag:enemy, has:health, near(@player, 5.0), and/or/not."),
            );
        }
        Ok(ast) => {
            if let Some(known) = known_entities {
                for name in ast.referenced_names() {
                    if !known.contains(name) {
                        push_err(
                            diags,
                            "E_SELECTOR_UNKNOWN_ENTITY",
                            path,
                            format!("selector '{raw}' references unknown entity '@{name}'"),
                            Some(
                                "Ensure the referenced @entity is declared in scene.entities or use a tag:/has: selector.",
                            ),
                        );
                    }
                }
            }
        }
    }
}

/// Statically validate a TestSpec.
pub fn validate_test(test: &TestSpec) -> ValidationReport {
    let mut diags = Vec::new();

    if test.name.trim().is_empty() {
        push_err(
            &mut diags,
            "E_INVALID_TEST_SPEC",
            "name",
            "test name must not be empty",
            Some("Provide a descriptive test name."),
        );
    }
    if test.scene.trim().is_empty() {
        push_err(
            &mut diags,
            "E_INVALID_TEST_SPEC",
            "scene",
            "test scene path must not be empty",
            Some("Set scene to a valid scene file path."),
        );
    }
    if test.ticks == 0 {
        push_err(
            &mut diags,
            "E_INVALID_TEST_SPEC",
            "ticks",
            "test must run at least 1 tick",
            Some("Set ticks >= 1, e.g. 60."),
        );
    }
    if test.fixed_hz == 0 || test.fixed_hz > 1000 {
        push_err(
            &mut diags,
            "E_INVALID_FIXED_HZ",
            "fixed_hz",
            format!("fixed_hz {} must be in 1..=1000", test.fixed_hz),
            Some("Use 60 or 120 Hz."),
        );
    }
    if test.asserts.is_empty() {
        push_err(
            &mut diags,
            "E_EMPTY_TEST_ASSERTS",
            "asserts",
            "test must contain at least one assertion",
            Some("Add at least one assertion such as entity_exists or no_floating."),
        );
    }

    for (idx, inp) in test.inputs.iter().enumerate() {
        if inp.tick > test.ticks {
            push_warn(
                &mut diags,
                "W_INPUT_AFTER_TEST_END",
                format!("inputs[{idx}].tick"),
                format!(
                    "input scheduled at tick {} exceeds test.ticks ({})",
                    inp.tick, test.ticks
                ),
                Some("Increase test.ticks or schedule the input earlier."),
            );
        }
    }

    for (idx, assert_spec) in test.asserts.iter().enumerate() {
        let base = format!("asserts[{idx}]");
        match assert_spec {
            TestAssertSpec::EntityExists { selector }
            | TestAssertSpec::EntityCount { selector, .. }
            | TestAssertSpec::NoInterpenetration { selector } => {
                validate_selector_ref(selector, &format!("{base}.selector"), None, &mut diags);
            }
            TestAssertSpec::PositionNear {
                selector,
                tolerance,
                ..
            } => {
                validate_selector_ref(selector, &format!("{base}.selector"), None, &mut diags);
                if !tolerance.is_finite() || *tolerance <= 0.0 {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.tolerance"),
                        format!("tolerance {tolerance} must be finite and > 0"),
                        Some("Set a positive tolerance in world units, e.g. 0.05."),
                    );
                }
            }
            TestAssertSpec::NoFloating { selector, max_gap } => {
                validate_selector_ref(selector, &format!("{base}.selector"), None, &mut diags);
                if !max_gap.is_finite() || *max_gap < 0.0 {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.max_gap"),
                        format!("max_gap {max_gap} must be finite and >= 0"),
                        Some("Use a small non-negative gap tolerance, e.g. 0.02."),
                    );
                }
            }
            TestAssertSpec::Contact { a, b } => {
                validate_selector_ref(a, &format!("{base}.a"), None, &mut diags);
                validate_selector_ref(b, &format!("{base}.b"), None, &mut diags);
            }
            TestAssertSpec::ScultaModelLoaded { selector, .. } => {
                validate_selector_ref(selector, &format!("{base}.selector"), None, &mut diags);
            }
            TestAssertSpec::AudioEventFired { sfx, .. } => {
                if !is_valid_ident(sfx) {
                    push_err(
                        &mut diags,
                        "E_INVALID_SFX_NAME",
                        format!("{base}.sfx"),
                        format!("invalid SFX name '{sfx}'"),
                        Some("Use an ASCII identifier matching [A-Za-z0-9_-]+."),
                    );
                }
            }
            TestAssertSpec::AudioBusPeakAbove { bus, min_db } => {
                if !is_valid_ident(bus) || !min_db.is_finite() {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        base.clone(),
                        "audio_bus_peak_above requires a valid bus name and finite min_db",
                        Some(
                            "Example: { \"kind\": \"audio_bus_peak_above\", \"bus\": \"master\", \"min_db\": -40.0 }",
                        ),
                    );
                }
            }
            TestAssertSpec::AudioNoClipping => {}
            TestAssertSpec::AnimPoseDeterministic { joints, .. } => {
                if *joints == 0 {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.joints"),
                        "anim_pose_deterministic requires joints >= 1",
                        Some("Use joints: 16 (procedural humanoid) or any positive integer."),
                    );
                }
            }
            TestAssertSpec::UiSnapshotValid { ui_path, .. } => {
                if ui_path.trim().is_empty() {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.ui_path"),
                        "ui_snapshot_valid requires a non-empty ui_path",
                        Some(r#"Example: { "kind": "ui_snapshot_valid", "ui_path": "examples/anim_ui_demo/hud.ui.json", "min_nodes": 7 }"#),
                    );
                }
            }
            TestAssertSpec::NavPathDeterministic { start, goal, .. } => {
                if !start.iter().all(|v| v.is_finite()) || !goal.iter().all(|v| v.is_finite()) {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.start"),
                        "nav_path_deterministic requires finite start and goal coordinates",
                        Some(r#"Example: { "kind": "nav_path_deterministic", "start": [-7.0, 0.0, 0.0], "goal": [7.0, 0.0, 0.0] }"#),
                    );
                }
            }
            TestAssertSpec::ImageMatchesReference { reference_png, width, height, .. } => {
                if reference_png.trim().is_empty() || *width == 0 || *height == 0 {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.reference_png"),
                        "image_matches_reference requires non-empty reference_png and positive width/height",
                        Some(r#"Example: { "kind": "image_matches_reference", "reference_png": "examples/nav_gi_demo/reference_visbuffer_ddgi.png" }"#),
                    );
                }
            }
            TestAssertSpec::ScriptDeterministic {
                ticks,
                entity,
                field,
                expected,
                ..
            } => {
                if *ticks == 0 || *ticks > 100_000 {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.ticks"),
                        "script_deterministic ticks must be in 1..=100000",
                        None,
                    );
                }
                let specified = [entity.is_some(), field.is_some(), expected.is_some()];
                if specified.iter().any(|&x| x) && !specified.iter().all(|&x| x) {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.field"),
                        "script_deterministic requires entity, field and expected together",
                        None,
                    );
                }
            }
            TestAssertSpec::HotReloadDeterministic { .. } => {}
            TestAssertSpec::UnifiedRollbackDeterministic { .. }
            | TestAssertSpec::CharacterDeterministic { .. }
            | TestAssertSpec::ReplayVerified { .. } => {}
            TestAssertSpec::GpuDrivenFrame { grid, .. } => {
                if grid.is_some_and(|g| g == 0 || g > 64) {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.grid"),
                        "gpu_driven_frame grid must be in 1..=64",
                        None,
                    );
                }
            }
            TestAssertSpec::GpuLodExact { grid, .. } => {
                if grid.is_some_and(|g| g == 0 || g > 64) {
                    push_err(&mut diags, "E_INVALID_TEST_SPEC", format!("{base}.grid"), "gpu_lod_exact grid must be in 1..=64", None);
                }
            }
            TestAssertSpec::OpenWorldStreamed { .. } | TestAssertSpec::RagdollWithinLimits { .. } => {}
            TestAssertSpec::NetCharacterSynced { loss_pct, .. } => {
                if loss_pct.is_some_and(|l| !(0.0..=50.0).contains(&l)) {
                    push_err(&mut diags, "E_INVALID_TEST_SPEC", format!("{base}.loss_pct"), "net_character_synced loss_pct must be in 0..=50", None);
                }
            }
            TestAssertSpec::LateJoinSynced { ticks, join_tick, .. } => {
                if let (Some(t), Some(j)) = (ticks, join_tick)
                    && (*j == 0 || j >= t)
                {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.join_tick"),
                        "late_join_synced join_tick must be in 1..ticks",
                        None,
                    );
                }
            }
            TestAssertSpec::ClusterCullingConservative { backend, .. } => {
                if let Some(b) = backend
                    && !matches!(b.as_str(), "auto" | "gpu" | "cpu")
                {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.backend"),
                        "cluster_culling_conservative backend must be auto, gpu or cpu",
                        None,
                    );
                }
            }
            TestAssertSpec::VirtualGeometryBudget {
                error_threshold, ..
            } => {
                if !error_threshold.is_finite() || *error_threshold < 0.0 {
                    push_err(
                        &mut diags,
                        "E_INVALID_TEST_SPEC",
                        format!("{base}.error_threshold"),
                        "virtual_geometry_budget error_threshold must be finite and >= 0",
                        None,
                    );
                }
            }
            TestAssertSpec::ComponentEquals {
                selector,
                component,
                ..
            } => {
                validate_selector_ref(selector, &format!("{base}.selector"), None, &mut diags);
                if !is_valid_ident(component) {
                    push_err(
                        &mut diags,
                        "E_INVALID_COMPONENT_NAME",
                        format!("{base}.component"),
                        format!("invalid component name '{component}'"),
                        Some("Use an ASCII identifier matching [A-Za-z0-9_-]+."),
                    );
                }
            }
        }
    }

    ValidationReport::from_diagnostics(diags)
}
