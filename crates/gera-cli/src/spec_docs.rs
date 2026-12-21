use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SpecTopic {
    All,
    Scene,
    Mechanics,
    Selectors,
    Net,
    Test,
    Sculta,
}

pub fn render_topic(topic: SpecTopic) -> &'static str {
    match topic {
        SpecTopic::All => ALL_DOC,
        SpecTopic::Scene => SCENE_DOC,
        SpecTopic::Mechanics => MECHANICS_DOC,
        SpecTopic::Selectors => SELECTORS_DOC,
        SpecTopic::Net => NET_DOC,
        SpecTopic::Test => TEST_DOC,
        SpecTopic::Sculta => SCULTA_DOC,
    }
}

const ALL_DOC: &str = r#"Gera Declarative Spec (v0.1) — Quick Index
Formats: JSON (.json) and RON (.ron). Strict schema (unknown fields rejected).
Topics (run: gera spec --topic <name>):
  scene      Entities, transforms, relational place.on, meshes, lights, cameras
  mechanics  Declarative trigger -> action rules (on_tick, on_input, on_contact, on_near)
  selectors  Semantic addressing: @name, tag:<t>, has:<c>, near(<sel>, <r>), and/or/not
  net        Multiplayer sync annotations (sync, authority, interpolation)
  test       Deterministic headless test specs (ticks, inputs, spatial/ECS asserts)
  sculta     Procedural 3D assets via sculta:<path> URIs + parameters + LOD
Tip: add --json-schema to output Draft 2020-12 JSON Schema."#;

const SCENE_DOC: &str = r#"Gera Scene Spec (*.scene.json / *.scene.ron)
Top-level: name, description?, gravity?: [x,y,z], ambient_light?, entities[], lights[], cameras[], mechanics[]
Entity:
  name: "[A-Za-z0-9_-]+" (unique; addressed as @name)
  tags?: ["ground", "enemy"]
  transform?: { position:[x,y,z], rotation_deg:[rx,ry,rz], scale:[sx,sy,sz] }
  place?: { on: "@floor", align: "center|min_x|max_x|min_z|max_z|top|bottom", offset:[x,y,z] }
  mesh?: { kind: "box|sphere|cylinder|capsule|plane|sculta|gltf", ... }
  material?: { base_color:[r,g,b,a], metallic, roughness, emissive? }
  collider?: { shape: "auto|box|sphere|capsule", ... }
  net?: { sync:[...], authority:"server|client_predicted|local_only", interpolation? }
  components?: { "<key>": <json> }
Cameras: { name, position, look_at: [x,y,z] | "@entity", fov_deg, active }
Lights:  { name, kind: "directional|point|spot", color, intensity, position?, direction?, shadows }"#;

const MECHANICS_DOC: &str = r#"Gera Mechanics Spec (inside scene.mechanics[])
Each mechanic: { name, enabled?: true, trigger, actions: [ ... ] }
Triggers (kind):
  on_tick
  on_input   { action: "jump", selector?: "@player" }
  on_contact { a: "@player", b: "tag:pickup" }
  on_near    { a: "@player", b: "tag:enemy", radius: 3.0 }
Actions (kind):
  move          { target: "@player", velocity: [x,y,z] }
  apply_impulse { target: "@player", impulse: [x,y,z] }
  set_component { target: "@player", component: "hp", value: 100 }
  spawn         { entity: { ...EntitySpec } }
  despawn       { target: "tag:pickup and near(@player, 1.0)" }
  emit_event    { name: "scored", payload?: {...} }"#;

const SELECTORS_DOC: &str = r#"Gera Semantic Selectors
Atoms:
  @<name>                Exact entity by unique name (e.g. @player)
  tag:<tag>              Entities carrying <tag> (e.g. tag:enemy)
  has:<component>        Entities having custom component <component>
  near(<sel>, <radius>)  Entities within Euclidean radius > 0 of <sel>
Combinators (precedence: not > and > or, parentheses allowed):
  not <expr>
  <expr> and <expr>
  <expr> or <expr>
Example: tag:enemy and not has:dead and near(@player, 8.0)"#;

const NET_DOC: &str = r#"Gera Networking Spec (maps to gera-net / bevy_replicon)
Project-level (project.net):
  mode: "singleplayer|host_client|dedicated", tick_rate_hz: 20, max_players: 6
Entity-level (entity.net):
  sync: ["transform", "velocity", "state", {"custom": "score"}]
  authority: "server" | "client_predicted" | "local_only"
  interpolation?: "none" | "linear" | "hermite"
  tick_rate_hz?: 1..=240
Rules: local_only must have empty sync; replicated entities must sync >= 1 field."#;

const TEST_DOC: &str = r#"Gera Deterministic Test Spec (*.test.json / *.test.ron)
Fields: name, scene, seed, fixed_hz (default 60), ticks (>0), inputs[], asserts[], net_clients?
Inputs:  { tick, action, pressed?: true, client_id? }
Asserts (kind):
  entity_exists       { selector }
  entity_count        { selector, expected }
  position_near       { selector, expected: [x,y,z], tolerance }
  no_floating         { selector, max_gap }
  no_interpenetration { selector }
  contact             { a, b }
  component_equals    { selector, component, expected }"#;

const SCULTA_DOC: &str = r#"Gera Sculta 3D Asset Integration (external CLI/MCP, zero GPL linking)
Inside entity.mesh:
  { "kind": "sculta", "asset": "sculta:assets/hero.sculta", "params": { "height": 1.8 }, "lod": 0 }
Rules:
  - asset must start with sculta: and contain no .. traversal
  - params keys are ASCII identifiers with finite f32 values
  - lod is optional 0..=4 (0 = highest detail)
  - Cached by SHA-256 into .glb (Y-up, matching Bevy coordinates)."#;
