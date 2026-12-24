pub mod selector;
pub mod types;
pub mod validate;

use std::fs;
use std::path::Path;

use schemars::{Schema, schema_for};
use serde::de::DeserializeOwned;
use thiserror::Error;

pub use selector::{Selector, SelectorError, is_valid_ident};
pub use types::{
    ActionSpec, AlignSpec, AmbientLightSpec, CameraSpec, CameraTarget, ColliderSpec, ColorRgb,
    ColorRgba, DeterministicSpec, EntitySpec, LightKind, LightSpec, MaterialSpec, MechanicSpec,
    MeshSpec, NetAuthority, NetEntitySpec, NetInterpolation, NetMode, NetSyncField, PlaceSpec,
    ProjectNetSpec, ProjectSpec, SceneSpec, ScultaConfigSpec, TestAssertSpec, TestInputSpec,
    TestSpec, TransformSpec, TriggerSpec, Vec2, Vec3,
};
pub use types::{
    AdsrSpec, AudioBusSpec, AudioSpec, DuckSpec, FilterKindSpec, FilterSpec, FmSpec,
    PitchSweepSpec, RolloffSpec, SfxLayerSpec, SfxSpec, WaveformSpec,
};
pub use validate::{
    Diagnostic, Severity, ValidationReport, validate_project, validate_scene, validate_test,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Ron,
}

impl Format {
    pub fn from_path(path: &Path) -> Result<Self, LoadError> {
        match path.extension().and_then(|e| e.to_str()) {
            Some("json") => Ok(Self::Json),
            Some("ron") => Ok(Self::Ron),
            other => Err(LoadError::UnsupportedExtension(
                other.unwrap_or("<none>").to_owned(),
            )),
        }
    }
}

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("failed to read file: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported file extension '{0}': expected .json or .ron")]
    UnsupportedExtension(String),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("RON parse error: {0}")]
    Ron(#[from] ron::error::SpannedError),
}

pub fn load_str<T: DeserializeOwned>(contents: &str, format: Format) -> Result<T, LoadError> {
    match format {
        Format::Json => Ok(serde_json::from_str(contents)?),
        Format::Ron => Ok(ron::from_str(contents)?),
    }
}

pub fn load_file<T: DeserializeOwned>(path: &Path) -> Result<T, LoadError> {
    let format = Format::from_path(path)?;
    let contents = fs::read_to_string(path)?;
    load_str(&contents, format)
}

pub fn load_scene_str(contents: &str, format: Format) -> Result<SceneSpec, LoadError> {
    load_str(contents, format)
}

pub fn load_scene_file(path: &Path) -> Result<SceneSpec, LoadError> {
    load_file(path)
}

pub fn load_project_str(contents: &str, format: Format) -> Result<ProjectSpec, LoadError> {
    load_str(contents, format)
}

pub fn load_project_file(path: &Path) -> Result<ProjectSpec, LoadError> {
    load_file(path)
}

pub fn load_test_str(contents: &str, format: Format) -> Result<TestSpec, LoadError> {
    load_str(contents, format)
}

pub fn load_test_file(path: &Path) -> Result<TestSpec, LoadError> {
    load_file(path)
}

/// Generate JSON Schema (Draft 2020-12) for ProjectSpec.
pub fn project_json_schema() -> Schema {
    schema_for!(ProjectSpec)
}

/// Generate JSON Schema (Draft 2020-12) for SceneSpec.
pub fn scene_json_schema() -> Schema {
    schema_for!(SceneSpec)
}

/// Generate JSON Schema (Draft 2020-12) for TestSpec.
pub fn test_json_schema() -> Schema {
    schema_for!(TestSpec)
}

#[cfg(test)]
mod tests {
    use super::{
        Format, SceneSpec, Selector, load_scene_str, project_json_schema, scene_json_schema,
        test_json_schema, validate_scene, validate_test,
    };
    use crate::types::{
        ActionSpec, AlignSpec, CameraSpec, CameraTarget, EntitySpec, LightKind, LightSpec,
        MechanicSpec, MeshSpec, NetAuthority, NetEntitySpec, NetSyncField, PlaceSpec,
        TestAssertSpec, TestSpec, TransformSpec, TriggerSpec,
    };
    use std::collections::BTreeMap;

    #[test]
    fn selector_parses_all_constructs_and_precedence() {
        let Ok(sel) = Selector::parse("tag:enemy and not has:dead or near(@player, 5.5)") else {
            panic!("failed to parse valid selector");
        };
        assert_eq!(sel.referenced_names(), vec!["player"]);
        assert_eq!(
            sel.to_string(),
            "tag:enemy and not has:dead or near(@player, 5.5)"
        );

        let Ok(grouped) = Selector::parse("not (@a or @b) and has:health") else {
            panic!("failed to parse grouped selector");
        };
        assert_eq!(grouped.referenced_names(), vec!["a", "b"]);
    }

    #[test]
    fn selector_rejects_invalid_syntax() {
        assert!(Selector::parse("").is_err());
        assert!(Selector::parse("@").is_err());
        assert!(Selector::parse("near(@player, 0)").is_err());
        assert!(Selector::parse("near(@player, -2.0)").is_err());
        assert!(Selector::parse("tag:").is_err());
        assert!(Selector::parse("@a and").is_err());
        assert!(Selector::parse("unknown_token").is_err());
    }

    #[test]
    fn valid_scene_passes_json_and_ron_roundtrip() {
        let scene = SceneSpec {
            schema_version: "0.1".to_owned(),
            name: "test_arena".to_owned(),
            description: Some("Minimal valid scene".to_owned()),
            gravity: Some([0.0, -9.81, 0.0]),
            ambient_light: None,
            entities: vec![
                EntitySpec {
                    name: "floor".to_owned(),
                    tags: vec!["ground".to_owned()],
                    transform: Some(TransformSpec::default()),
                    place: None,
                    mesh: Some(MeshSpec::Plane { size: [20.0, 20.0] }),
                    material: None,
                    collider: None,
                    net: None,
                    components: BTreeMap::new(),
                },
                EntitySpec {
                    name: "player".to_owned(),
                    tags: vec!["actor".to_owned()],
                    transform: None,
                    place: Some(PlaceSpec {
                        on: "@floor".to_owned(),
                        align: AlignSpec::Center,
                        offset: [0.0, 0.0, 0.0],
                    }),
                    mesh: Some(MeshSpec::Sculta {
                        asset: "sculta:assets/hero.sculta".to_owned(),
                        params: BTreeMap::from([("height".to_owned(), 1.8)]),
                        lod: Some(0),
                        script: None,
                        options: None,
                    }),
                    material: None,
                    collider: None,
                    net: Some(NetEntitySpec {
                        sync: vec![NetSyncField::Transform, NetSyncField::State],
                        authority: NetAuthority::ClientPredicted,
                        interpolation: None,
                        tick_rate_hz: Some(20),
                    }),
                    components: BTreeMap::new(),
                },
            ],
            lights: vec![LightSpec {
                name: "sun".to_owned(),
                kind: LightKind::Directional,
                color: [1.0, 0.98, 0.92],
                intensity: 10_000.0,
                position: None,
                direction: Some([-0.4, -1.0, -0.3]),
                shadows: true,
            }],
            cameras: vec![CameraSpec {
                name: "main_cam".to_owned(),
                position: [0.0, 6.0, 10.0],
                look_at: CameraTarget::Entity("@player".to_owned()),
                fov_deg: 60.0,
                active: true,
            }],
            mechanics: vec![MechanicSpec {
                name: "move_forward".to_owned(),
                enabled: true,
                trigger: TriggerSpec::OnInput {
                    action: "forward".to_owned(),
                    selector: Some("@player".to_owned()),
                },
                actions: vec![ActionSpec::Move {
                    target: "@player".to_owned(),
                    velocity: [0.0, 0.0, -5.0],
                }],
            }],
            audio: None,
        };

        let report = validate_scene(&scene);
        assert!(
            report.valid,
            "expected valid scene, got: {:?}",
            report.diagnostics
        );
        assert_eq!(report.error_count, 0);

        let Ok(json_str) = serde_json::to_string_pretty(&scene) else {
            panic!("failed to serialize scene to JSON");
        };
        let Ok(from_json) = load_scene_str(&json_str, Format::Json) else {
            panic!("failed to deserialize scene from JSON");
        };
        assert_eq!(from_json, scene);

        let Ok(ron_str) = ron::ser::to_string(&scene) else {
            panic!("failed to serialize scene to RON");
        };
        let Ok(from_ron) = load_scene_str(&ron_str, Format::Ron) else {
            panic!("failed to deserialize scene from RON");
        };
        assert_eq!(from_ron, scene);
    }

    #[test]
    fn invalid_scene_reports_expected_error_codes() {
        let scene = SceneSpec {
            schema_version: "0.1".to_owned(),
            name: "broken".to_owned(),
            description: None,
            gravity: None,
            ambient_light: None,
            entities: vec![
                EntitySpec {
                    name: "dup".to_owned(),
                    tags: vec![],
                    transform: None,
                    place: Some(PlaceSpec {
                        on: "@missing_floor".to_owned(),
                        align: AlignSpec::Center,
                        offset: [0.0, 0.0, 0.0],
                    }),
                    mesh: Some(MeshSpec::Sculta {
                        asset: "bad_prefix/model.sculta".to_owned(),
                        params: BTreeMap::new(),
                        lod: Some(9),
                        script: None,
                        options: None,
                    }),
                    material: None,
                    collider: None,
                    net: Some(NetEntitySpec {
                        sync: vec![],
                        authority: NetAuthority::Server,
                        interpolation: None,
                        tick_rate_hz: Some(0),
                    }),
                    components: BTreeMap::new(),
                },
                EntitySpec {
                    name: "dup".to_owned(),
                    tags: vec![],
                    transform: None,
                    place: None,
                    mesh: None,
                    material: None,
                    collider: None,
                    net: None,
                    components: BTreeMap::new(),
                },
            ],
            lights: vec![],
            cameras: vec![],
            mechanics: vec![MechanicSpec {
                name: "bad_mech".to_owned(),
                enabled: true,
                trigger: TriggerSpec::OnContact {
                    a: "@dup".to_owned(),
                    b: "near(@dup, -1)".to_owned(),
                },
                actions: vec![],
            }],
            audio: None,
        };

        let report = validate_scene(&scene);
        assert!(!report.valid);
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(
            codes.contains(&"E_DUPLICATE_ENTITY_NAME"),
            "codes: {codes:?}"
        );
        assert!(
            codes.contains(&"E_PLACE_TARGET_NOT_FOUND"),
            "codes: {codes:?}"
        );
        assert!(codes.contains(&"E_INVALID_SCULTA_REF"), "codes: {codes:?}");
        assert!(
            codes.contains(&"E_INVALID_SCULTA_PARAM"),
            "codes: {codes:?}"
        );
        assert!(codes.contains(&"E_INVALID_NET_CONFIG"), "codes: {codes:?}");
        assert!(
            codes.contains(&"E_EMPTY_MECHANIC_ACTIONS"),
            "codes: {codes:?}"
        );
        assert!(codes.contains(&"E_INVALID_SELECTOR"), "codes: {codes:?}");
    }

    #[test]
    fn placement_cycle_is_detected() {
        let scene = SceneSpec {
            schema_version: "0.1".to_owned(),
            name: "cycle".to_owned(),
            description: None,
            gravity: None,
            ambient_light: None,
            entities: vec![
                EntitySpec {
                    name: "a".to_owned(),
                    tags: vec![],
                    transform: None,
                    place: Some(PlaceSpec {
                        on: "@b".to_owned(),
                        align: AlignSpec::Center,
                        offset: [0.0, 0.0, 0.0],
                    }),
                    mesh: None,
                    material: None,
                    collider: None,
                    net: None,
                    components: BTreeMap::new(),
                },
                EntitySpec {
                    name: "b".to_owned(),
                    tags: vec![],
                    transform: None,
                    place: Some(PlaceSpec {
                        on: "@a".to_owned(),
                        align: AlignSpec::Center,
                        offset: [0.0, 0.0, 0.0],
                    }),
                    mesh: None,
                    material: None,
                    collider: None,
                    net: None,
                    components: BTreeMap::new(),
                },
            ],
            lights: vec![],
            cameras: vec![],
            mechanics: vec![],
            audio: None,
        };

        let report = validate_scene(&scene);
        assert!(report.diagnostics.iter().any(|d| d.code == "E_PLACE_CYCLE"));
    }

    #[test]
    fn json_schemas_generate_valid_json() {
        for schema in [
            project_json_schema(),
            scene_json_schema(),
            test_json_schema(),
        ] {
            let Ok(text) = serde_json::to_string_pretty(&schema) else {
                panic!("failed to serialize JSON schema");
            };
            assert!(text.contains("\"$schema\""));
            assert!(text.contains("\"properties\""));
        }
    }

    #[test]
    fn validate_test_spec_works() {
        let test = TestSpec {
            schema_version: "0.1".to_owned(),
            name: "player_grounded".to_owned(),
            scene: "examples/minimal_scene.json".to_owned(),
            seed: 42,
            fixed_hz: 60,
            ticks: 120,
            inputs: vec![],
            asserts: vec![
                TestAssertSpec::EntityExists {
                    selector: "@player".to_owned(),
                },
                TestAssertSpec::NoFloating {
                    selector: "@player".to_owned(),
                    max_gap: 0.02,
                },
            ],
            net_clients: None,
        };
        let report = validate_test(&test);
        assert!(report.valid, "diagnostics: {:?}", report.diagnostics);
    }
}
