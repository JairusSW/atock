mod db;
mod peer;
mod server;
mod state;
mod sys;

use anyhow::Result;
use atock_core::config::Config;
use std::sync::Arc;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::load()?;
    let daemon = state::DaemonState::init(config.clone())?;

    eprintln!(
        "atockd listening (host={}, slots={}, boot={})",
        config.host.name, config.host.cpu_slots, daemon.boot_id
    );

    // Kick off scheduler for any persisted background tasks
    daemon.schedule_and_broadcast().await;

    // Start peer sync supervisors (direct Tailscale/LAN + SSH fallback)
    peer::spawn_peer_supervisors(Arc::clone(&daemon));

    // Cooldown wake dispatcher
    {
        let d = Arc::clone(&daemon);
        tokio::spawn(async move {
            loop {
                d.wake_notify.notified().await;
                d.schedule_and_broadcast().await;
            }
        });
    }

    // Periodic maintenance: stall detection, orphan cleanup, ETA ticks (every 2s)
    {
        let d = Arc::clone(&daemon);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            loop {
                interval.tick().await;
                d.maintenance_tick().await;
            }
        });
    }

    // 1. Localhost HTTP server (for CLI queries, AtockBar, atock-tray, local agents)
    let local_app = server::build_router(Arc::clone(&daemon), false);
    let local_addr = config.host.local_http.clone();
    let local_handle = tokio::spawn(async move {
        match tokio::net::TcpListener::bind(&local_addr).await {
            Ok(listener) => {
                eprintln!("atockd local api: http://{local_addr}");
                if let Err(e) = axum::serve(listener, local_app).await {
                    eprintln!("atockd local api error: {e}");
                }
            }
            Err(e) => eprintln!("atockd failed binding local api {local_addr}: {e}"),
        }
    });

    // 2. Cluster TCP HTTP server (authenticated via Bearer token, for Tailscale/LAN & SSH tunnels)
    let cluster_app = server::build_router(Arc::clone(&daemon), true);
    let cluster_addr = config.host.listen.clone();
    let cluster_handle = tokio::spawn(async move {
        if cluster_addr.is_empty() {
            return;
        }
        match tokio::net::TcpListener::bind(&cluster_addr).await {
            Ok(listener) => {
                eprintln!("atockd peer api: http://{cluster_addr}");
                if let Err(e) = axum::serve(listener, cluster_app).await {
                    eprintln!("atockd peer api error: {e}");
                }
            }
            Err(e) => eprintln!("atockd failed binding peer api {cluster_addr}: {e}"),
        }
    });

    // 3. Local Unix socket server (for `atock` foreground full-stdio execution)
    let sock_path = config.host.socket_path.clone();
    let unix_daemon = Arc::clone(&daemon);
    let unix_handle = tokio::spawn(async move {
        eprintln!("atockd unix exec: {}", sock_path.display());
        if let Err(e) = server::serve_unix_exec(unix_daemon, &sock_path).await {
            eprintln!("atockd unix socket error: {e}");
        }
    });

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            eprintln!("atockd shutting down");
        }
        _ = local_handle => {}
        _ = cluster_handle => {}
        _ = unix_handle => {}
    }

    let _ = std::fs::remove_file(&config.host.socket_path);
    Ok(())
}
