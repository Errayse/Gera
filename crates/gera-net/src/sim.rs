use gera_core::{GeraConfig, InputEvent};
use gera_scene::spawn_scene_headless_with_config;
use gera_schema::SceneSpec;
use serde::{Deserialize, Serialize};

use crate::bitpack::EntityNetState;
use crate::client::{NetClient, max_entity_position_error};
use crate::interest::InterestConfig;
use crate::server::NetServer;
use crate::transport::{NetworkProfile, PeerId, SERVER_PEER, SimulatedNetwork};
use crate::NetError;

/// Configuration for a deterministic high-level multiplayer simulation run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetSimConfig {
    pub clients: usize,
    pub ticks: u64,
    pub budget_ticks: u64,
    pub fixed_hz: u16,
    pub seed: u64,
    pub network: NetworkProfile,
    pub interest: InterestConfig,
    pub convergence_tolerance: f32,
}

impl Default for NetSimConfig {
    fn default() -> Self {
        Self {
            clients: 2,
            ticks: 30,
            budget_ticks: 30,
            fixed_hz: 60,
            seed: 42,
            network: NetworkProfile::default(),
            interest: InterestConfig {
                enabled: false,
                ..InterestConfig::default()
            },
            convergence_tolerance: 0.01,
        }
    }
}

/// JSON-serializable report returned by `run_net_simulation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetSimReport {
    pub ticks: u64,
    pub clients: usize,
    pub converged: bool,
    pub ticks_to_converge: Option<u64>,
    pub rollback_count: u64,
    pub max_position_error: f32,
    pub server_hash: String,
    pub client_hashes: Vec<String>,
    pub packets_sent: u64,
    pub packets_dropped: u64,
    pub bytes_sent: u64,
    pub delta_compression_ratio: f64,
}

/// Run a deterministic 1-server + N-client simulation over `SimulatedNetwork`.
pub fn run_net_simulation(
    scene: &SceneSpec,
    inputs: &[InputEvent],
    config: &NetSimConfig,
) -> Result<NetSimReport, NetError> {
    let client_count = config.clients.max(1);
    let net = SimulatedNetwork::new(config.network);

    let app_cfg = GeraConfig {
        fixed_hz: config.fixed_hz,
        seed: config.seed,
        gravity: scene.gravity.unwrap_or([0.0, -9.81, 0.0]),
        schedule_shuffle_seed: None,
    };

    let (server_app, _) = spawn_scene_headless_with_config(scene, app_cfg)?;
    let mut server = NetServer::new(server_app, net.endpoint(SERVER_PEER), config.interest);

    let mut clients = Vec::with_capacity(client_count);
    for idx in 0..client_count {
        let peer = PeerId((idx + 1) as u32);
        server.register_client(peer);
        let (client_app, _) = spawn_scene_headless_with_config(scene, app_cfg)?;
        clients.push(NetClient::new(idx as u8, client_app, net.endpoint(peer)));
    }

    // Main simulation ticks.
    for tick in 0..config.ticks {
        for (idx, client) in clients.iter_mut().enumerate() {
            let cid = idx as u8;
            let tick_inputs: Vec<InputEvent> = inputs
                .iter()
                .filter(|inp| {
                    inp.tick == tick && inp.client_id.unwrap_or(0) == cid
                })
                .cloned()
                .collect();
            client.step_and_sync(&tick_inputs)?;
        }
        server.step_and_broadcast()?;
        net.advance_tick();
    }

    // Convergence window: allow in-flight packets & retransmissions to settle within budget_ticks.
    let mut converged = false;
    let mut ticks_to_converge = None;

    for extra in 0..=config.budget_ticks {
        let server_hash = server.state_hash();
        let server_entities = EntityNetState::from_world_snapshot(&server.app().snapshot());
        let all_match = clients.iter().all(|c| {
            let c_entities = EntityNetState::from_world_snapshot(&c.app().snapshot());
            let err = max_entity_position_error(&c_entities, &server_entities);
            c.state_hash() == server_hash && err <= config.convergence_tolerance
        });
        if all_match {
            converged = true;
            ticks_to_converge = Some(extra);
            break;
        }
        if extra < config.budget_ticks {
            for client in &mut clients {
                client.step_and_sync(&[])?;
            }
            server.step_and_broadcast()?;
            net.advance_tick();
        }
    }

    let server_hash = server.state_hash();
    let client_hashes: Vec<String> = clients
        .iter()
        .map(|c| format!("{:#018x}", c.state_hash()))
        .collect();
    let rollback_count: u64 = clients.iter().map(NetClient::rollback_count).sum();
    let max_position_error = clients
        .iter()
        .map(NetClient::max_position_error)
        .fold(0.0_f32, f32::max);
    let stats = net.stats();

    Ok(NetSimReport {
        ticks: config.ticks,
        clients: client_count,
        converged,
        ticks_to_converge,
        rollback_count,
        max_position_error,
        server_hash: format!("{server_hash:#018x}"),
        client_hashes,
        packets_sent: stats.packets_sent,
        packets_dropped: stats.packets_dropped,
        bytes_sent: stats.bytes_sent,
        delta_compression_ratio: server.delta_compression_ratio(),
    })
}
