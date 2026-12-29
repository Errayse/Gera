use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::error::RenderError;

/// Category of a pass inside the declarative `RenderGraph`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassKind {
    Compute,
    Shadow,
    MainPbr,
    HiZ,
    VisBuffer,
    Ddgi,
    VisResolve,
    Custom,
}

/// Declarative description of a single GPU render/compute pass and its resource edges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderPassNode {
    pub name: String,
    pub kind: PassKind,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
}

impl RenderPassNode {
    pub fn new(
        name: impl Into<String>,
        kind: PassKind,
        reads: impl IntoIterator<Item = impl Into<String>>,
        writes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            reads: reads.into_iter().map(Into::into).collect(),
            writes: writes.into_iter().map(Into::into).collect(),
        }
    }
}

/// Serializable summary of a compiled `RenderGraph` for AI-agent inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderGraphSummary {
    pub passes: Vec<RenderPassNode>,
    pub execution_order: Vec<String>,
    pub resources: Vec<String>,
}

impl RenderGraphSummary {
    /// Serialize the compiled render graph summary as compact JSON for AI agents.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Declarative GPU pass graph with resource-based topological sorting and cycle detection.
#[derive(Debug, Clone, Default)]
pub struct RenderGraph {
    passes: Vec<RenderPassNode>,
}

impl RenderGraph {
    pub fn new() -> Self {
        Self { passes: Vec::new() }
    }

    pub fn add_pass(&mut self, node: RenderPassNode) -> Result<(), RenderError> {
        if node.name.trim().is_empty() {
            return Err(RenderError::InvalidGraph(
                "pass name must not be empty".to_owned(),
            ));
        }
        if self.passes.iter().any(|p| p.name == node.name) {
            return Err(RenderError::InvalidGraph(format!(
                "duplicate pass name '{}'",
                node.name
            )));
        }
        self.passes.push(node);
        Ok(())
    }

    /// Build the standard Gera GPU-driven AAA frame graph.
    pub fn standard_aaa_graph(
        enable_shadows: bool,
        enable_frustum_culling: bool,
        enable_hiz: bool,
    ) -> Self {
        let mut graph = Self::new();

        if enable_shadows {
            let _ = graph.add_pass(RenderPassNode::new(
                "shadow_csm",
                PassKind::Shadow,
                ["gpu_instances", "mega_geometry", "csm_uniforms"],
                ["csm_shadow_array"],
            ));
        }

        let mut cull_reads = vec!["gpu_instances", "mesh_meta", "cull_uniforms"];
        if enable_hiz {
            cull_reads.push("hiz_pyramid_prev");
        }
        let cull_name = if enable_frustum_culling {
            "gpu_cull"
        } else {
            "gpu_dispatch_all"
        };
        let _ = graph.add_pass(RenderPassNode::new(
            cull_name,
            PassKind::Compute,
            cull_reads,
            ["indirect_draw_args", "visible_indices"],
        ));

        let mut pbr_reads = vec![
            "mega_geometry",
            "gpu_instances",
            "gpu_materials",
            "indirect_draw_args",
            "visible_indices",
            "scene_uniforms",
        ];
        if enable_shadows {
            pbr_reads.push("csm_shadow_array");
        }
        let _ = graph.add_pass(RenderPassNode::new(
            "main_pbr_indirect",
            PassKind::MainPbr,
            pbr_reads,
            ["color_target", "depth_target"],
        ));

        if enable_hiz {
            let _ = graph.add_pass(RenderPassNode::new(
                "hiz_build",
                PassKind::HiZ,
                ["depth_target"],
                ["hiz_pyramid"],
            ));
        }

        graph
    }

    /// Validate resource edges, topologically sort passes (Kahn's algorithm), and return a JSON-ready summary.
    pub fn compile(&self) -> Result<RenderGraphSummary, RenderError> {
        let n = self.passes.len();
        let mut writers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut resources: BTreeSet<String> = BTreeSet::new();

        for (idx, pass) in self.passes.iter().enumerate() {
            for r in &pass.reads {
                resources.insert(r.clone());
            }
            for w in &pass.writes {
                resources.insert(w.clone());
                writers.entry(w.as_str()).or_default().push(idx);
            }
        }

        let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let mut indegree = vec![0usize; n];

        for (reader_idx, pass) in self.passes.iter().enumerate() {
            for read_res in &pass.reads {
                if let Some(writer_list) = writers.get(read_res.as_str()) {
                    for &writer_idx in writer_list {
                        if writer_idx == reader_idx {
                            return Err(RenderError::InvalidGraph(format!(
                                "pass '{}' both reads and writes resource '{}' in the same pass",
                                pass.name, read_res
                            )));
                        }
                        if adj[writer_idx].insert(reader_idx) {
                            indegree[reader_idx] += 1;
                        }
                    }
                }
            }
        }

        // Deterministic Kahn's topological sort preserving insertion order as tie-breaker.
        let mut ready: VecDeque<usize> = VecDeque::new();
        for (idx, &deg) in indegree.iter().enumerate() {
            if deg == 0 {
                ready.push_back(idx);
            }
        }

        let mut order_indices = Vec::with_capacity(n);
        while let Some(u) = ready.pop_front() {
            order_indices.push(u);
            for &v in &adj[u] {
                indegree[v] -= 1;
                if indegree[v] == 0 {
                    ready.push_back(v);
                }
            }
        }

        if order_indices.len() != n {
            return Err(RenderError::InvalidGraph(
                "cycle detected in render graph pass dependencies".to_owned(),
            ));
        }

        let ordered_passes: Vec<RenderPassNode> = order_indices
            .iter()
            .map(|&i| self.passes[i].clone())
            .collect();
        let execution_order: Vec<String> = ordered_passes.iter().map(|p| p.name.clone()).collect();

        Ok(RenderGraphSummary {
            passes: ordered_passes,
            execution_order,
            resources: resources.into_iter().collect(),
        })
    }
}
