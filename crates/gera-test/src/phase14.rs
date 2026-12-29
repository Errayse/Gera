//! Декларативные проверки Этапа 14.

use std::path::Path;

use gera_schema::TestAssertSpec;

pub fn evaluate(spec: &TestAssertSpec) -> Result<(&'static str, bool, String), String> {
    match spec {
        TestAssertSpec::UnifiedRollbackDeterministic {
            scenario,
            expected_state_hash,
            min_rollbacks,
            expected_reloads,
        } => {
            let (s, base) = match scenario {
                Some(p) => crate::unified::load_scenario(Path::new(p))?,
                None => (
                    crate::unified::demo_scenario(),
                    Path::new(".").to_path_buf(),
                ),
            };
            let r = crate::unified::run_verified(&s, &base)?;
            let passed = r.matched
                && r.script_errors == 0
                && r.network.desyncs == 0
                && r.network.rollbacks >= *min_rollbacks
                && expected_state_hash
                    .as_ref()
                    .is_none_or(|h| h == &r.state_hash)
                && expected_reloads.is_none_or(|n| n == r.reloads_applied);
            Ok((
                "unified_rollback_deterministic",
                passed,
                format!(
                    "matched={} state_hash={} rollbacks={} desyncs={} reloads={} script_errors={}",
                    r.matched,
                    r.state_hash,
                    r.network.rollbacks,
                    r.network.desyncs,
                    r.reloads_applied,
                    r.script_errors
                ),
            ))
        }
        TestAssertSpec::ClusterCullingConservative {
            pack,
            asset,
            backend,
            expected_build_hash,
            min_visible,
        } => {
            let r = crate::clusters::call(&crate::clusters::ClusterArgs {
                path: pack.clone(),
                asset: asset.clone(),
                backend: backend.clone(),
                ..Default::default()
            })?;
            let hash = r["dag"]["build_hash"].as_str().unwrap_or_default();
            let visible = r["cpu"]["visible"].as_u64().unwrap_or(0) as usize;
            let missing = r["comparison"]["missing_on_gpu"].as_u64().unwrap_or(0);
            let passed = r["ok"] == true
                && missing == 0
                && visible >= *min_visible
                && (pack.is_none() || r["rebuilt"] == false)
                && expected_build_hash.as_ref().is_none_or(|h| h == hash);
            Ok((
                "cluster_culling_conservative",
                passed,
                format!(
                    "build_hash={} visible={} missing_on_gpu={} rebuilt={} gpu={}",
                    hash,
                    visible,
                    missing,
                    r["rebuilt"],
                    !r["gpu"].is_null()
                ),
            ))
        }
        _ => Err("неподдерживаемая проверка Этапа 14".to_owned()),
    }
}
