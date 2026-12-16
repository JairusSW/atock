use crate::state::DaemonState;
use atock_core::config::PeerConfig;
use atock_core::model::HostSnapshot;
use atock_core::watchdog::WatchdogState;
use futures_util::StreamExt;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};

pub fn spawn_peer_supervisors(state: Arc<DaemonState>) {
    for (name, pcfg) in state.config.peers.clone() {
        let st = Arc::clone(&state);
        let ssh_target = pcfg.ssh.clone();
        let peer_name = name.clone();
        tokio::spawn(async move {
            peer_loop(st, name, pcfg).await;
        });
        // Keep a persistent SSH ControlMaster tunnel open for every peer with an `ssh` target
        if let Some(target) = ssh_target {
            tokio::spawn(async move {
                ssh_master_loop(peer_name, target).await;
            });
        }
    }
}

/// Owns and supervises a persistent SSH ControlMaster connection to a peer so
/// `ssh`, `rsync`, and agent commands always have a warm, auto-healing tunnel ready.
async fn ssh_master_loop(_peer_name: String, ssh_target: String) {
    let mut backoff_secs = 2u64;

    loop {
        // If an external healthy ControlMaster is already open for this target, wait and re-check.
        let check_ok = Command::new("ssh")
            .args(["-O", "check", "-o", "BatchMode=yes", &ssh_target])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map(|s| s.success())
            .unwrap_or(false);

        if check_ok {
            backoff_secs = 2;
            tokio::time::sleep(Duration::from_secs(20)).await;
            continue;
        }

        // Clean up any stale ControlMaster socket before opening a fresh one.
        let _ = Command::new("ssh")
            .args(["-O", "exit", "-o", "BatchMode=yes", &ssh_target])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;

        let started = std::time::Instant::now();
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-N",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ControlMaster=yes",
            "-o",
            "ControlPersist=no",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "TCPKeepAlive=yes",
            "-o",
            "StrictHostKeyChecking=accept-new",
            &ssh_target,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);

        match cmd.spawn() {
            Ok(mut child) => {
                let _ = child.wait().await;
                if started.elapsed() >= Duration::from_secs(30) {
                    backoff_secs = 2;
                } else {
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                }
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(30);
            }
        }
    }
}

async fn peer_loop(state: Arc<DaemonState>, name: String, pcfg: PeerConfig) {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut backoff_secs = 2u64;

    loop {
        let mut connected = false;

        // 1. Try direct HTTP/SSE over Tailscale / LAN first
        if let Some(ref direct) = pcfg.direct {
            let base = direct.trim_end_matches('/');
            if stream_peer_sse(&state, &client, &name, &pcfg, base, "direct")
                .await
                .is_ok()
            {
                connected = true;
            }
        }

        // 2. Fallback to automatic SSH local port-forward tunnel
        if !connected {
            if let Some(ref ssh_target) = pcfg.ssh {
                if let Some((local_port, mut tunnel)) =
                    open_ssh_tunnel(ssh_target, pcfg.remote_port).await
                {
                    let base = format!("http://127.0.0.1:{local_port}");
                    if stream_peer_sse(&state, &client, &name, &pcfg, &base, "ssh")
                        .await
                        .is_ok()
                    {
                        connected = true;
                    }
                    let _ = tunnel.kill().await;
                    let _ = tunnel.wait().await;
                }
            }
        }

        if connected {
            backoff_secs = 2;
        } else {
            state.mark_peer_offline(&name).await;
            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    }
}

async fn stream_peer_sse(
    state: &Arc<DaemonState>,
    client: &reqwest::Client,
    name: &str,
    pcfg: &PeerConfig,
    base_url: &str,
    transport: &str,
) -> Result<(), ()> {
    let url = format!("{base_url}/v1/events");
    let resp = client
        .get(&url)
        .bearer_auth(&state.token)
        .header("Accept", "text/event-stream")
        .send()
        .await
        .map_err(|_| ())?;

    if !resp.status().is_success() {
        return Err(());
    }

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut got_any = false;
    let mut poll_interval = tokio::time::interval(Duration::from_secs(15));
    poll_interval.tick().await; // skip immediate tick

    // Initial watchdog state sync on connect/reconnect
    sync_watchdog_with_peer(state, client, base_url).await;

    loop {
        tokio::select! {
            chunk_opt = tokio::time::timeout(Duration::from_secs(35), stream.next()) => {
                let Ok(Some(chunk)) = chunk_opt else {
                    break;
                };
                let Ok(bytes) = chunk else {
                    break;
                };
                buf.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(idx) = buf.find("\n\n") {
                    let frame = buf[..idx].to_string();
                    buf = buf[idx + 2..].to_string();
                    for line in frame.lines() {
                        if let Some(data) = line.strip_prefix("data:") {
                            if let Ok(mut snap) = serde_json::from_str::<HostSnapshot>(data.trim()) {
                                snap.online = true;
                                snap.transport = Some(transport.to_string());
                                if snap.label.is_none() {
                                    snap.label = pcfg.label.clone();
                                }
                                if snap.tags.is_empty() {
                                    snap.tags = pcfg.tags.clone();
                                }
                                state.update_peer_snapshot(name, snap).await;
                                got_any = true;
                            }
                        }
                    }
                }
            }
            _ = poll_interval.tick() => {
                // Periodic snapshot refresh so peer state never goes stale across sleep/wake or quiet idle windows
                let snap_url = format!("{base_url}/v1/snapshot");
                if let Ok(r) = client.get(&snap_url).bearer_auth(&state.token).send().await {
                    if let Ok(mut snap) = r.json::<HostSnapshot>().await {
                        snap.online = true;
                        snap.transport = Some(transport.to_string());
                        if snap.label.is_none() {
                            snap.label = pcfg.label.clone();
                        }
                        if snap.tags.is_empty() {
                            snap.tags = pcfg.tags.clone();
                        }
                        state.update_peer_snapshot(name, snap).await;
                        got_any = true;
                    }
                    sync_watchdog_with_peer(state, client, base_url).await;
                } else {
                    break;
                }
            }
        }
    }

    if got_any { Ok(()) } else { Err(()) }
}

async fn sync_watchdog_with_peer(
    state: &Arc<DaemonState>,
    client: &reqwest::Client,
    base_url: &str,
) {
    let local = state.watchdog_state().await;
    let url = format!("{base_url}/v1/watchdog/sync");
    if let Ok(resp) = client
        .post(&url)
        .bearer_auth(&state.token)
        .timeout(Duration::from_secs(4))
        .json(&local)
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(remote_merged) = resp.json::<WatchdogState>().await {
                state.merge_watchdog_state(&remote_merged).await;
            }
        }
    }
}

async fn open_ssh_tunnel(ssh_target: &str, remote_port: u16) -> Option<(u16, Child)> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let local_port = listener.local_addr().ok()?.port();
    drop(listener);

    let forward = format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}");
    let mut child = Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=3",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=2",
            "-N",
            "-L",
            &forward,
            ssh_target,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;

    // Wait briefly until the tunnel accepts local TCP connections
    for _ in 0..25 {
        if let Ok(Some(_)) = child.try_wait() {
            return None;
        }
        if tokio::net::TcpStream::connect(("127.0.0.1", local_port))
            .await
            .is_ok()
        {
            return Some((local_port, child));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let _ = child.kill().await;
    let _ = child.wait().await;
    None
}
