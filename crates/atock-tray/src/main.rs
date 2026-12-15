use anyhow::Result;
use atock_core::config::Config;
use atock_core::format_duration_compact;
use atock_core::model::ClusterSnapshot;
use futures_util::StreamExt;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let waybar_stream = args.iter().any(|a| a == "--waybar");
    let cfg = Config::load()?;
    let base = format!("http://{}", cfg.host.local_http);

    if waybar_stream {
        return run_waybar_stream(&base).await;
    }

    #[cfg(target_os = "linux")]
    {
        run_linux_sni(&base).await
    }

    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("atock-tray is the Linux StatusNotifierItem taskbar widget (use AtockBar on macOS, or pass --waybar for JSON stream).");
        run_waybar_stream(&base).await
    }
}

async fn run_waybar_stream(base: &str) -> Result<()> {
    let client = reqwest::Client::new();
    let url = format!("{base}/v1/cluster/events");
    loop {
        if let Ok(resp) = client
            .get(&url)
            .header("Accept", "text/event-stream")
            .send()
            .await
        {
            let mut stream = resp.bytes_stream();
            let mut buf = String::new();
            while let Some(chunk) = stream.next().await {
                let Ok(bytes) = chunk else {
                    break;
                };
                buf.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(idx) = buf.find("\n\n") {
                    let frame = buf[..idx].to_string();
                    buf = buf[idx + 2..].to_string();
                    for line in frame.lines() {
                        if let Some(data) = line.strip_prefix("data:") {
                            if let Ok(cluster) = serde_json::from_str::<ClusterSnapshot>(data.trim())
                            {
                                print_waybar_json(&cluster);
                            }
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn print_waybar_json(cluster: &ClusterSnapshot) {
    let Some(local) = cluster.hosts.first() else {
        return;
    };
    let text = if local.pause.paused {
        "atock paused".to_string()
    } else if local.headline_wait_secs == 0 {
        "atock free".to_string()
    } else {
        format!("atock {}", format_duration_compact(local.headline_wait_secs))
    };
    let class = if local.pause.paused {
        "paused"
    } else if local
        .running
        .iter()
        .any(|t| t.stall.as_ref().is_some_and(|s| s.stalled))
    {
        "stalled"
    } else if !local.running.is_empty() {
        "busy"
    } else {
        "free"
    };
    let tooltip = format_tooltip(cluster);
    let out = serde_json::json!({
        "text": text,
        "tooltip": tooltip,
        "class": class,
    });
    println!("{}", serde_json::to_string(&out).unwrap_or_default());
}

fn format_tooltip(cluster: &ClusterSnapshot) -> String {
    let mut lines = Vec::new();
    for h in &cluster.hosts {
        let name = h.label.as_deref().unwrap_or(&h.host);
        if !h.online {
            lines.push(format!("{name}: offline"));
            continue;
        }
        lines.push(format!(
            "{name}: {} running, {} queued (next {})",
            h.running.len(),
            h.queued.len(),
            format_duration_compact(h.headline_wait_secs)
        ));
        for t in &h.running {
            lines.push(format!("  ▶ #{} [{}] {}", t.id, t.category, t.display_name()));
        }
        for t in &h.queued {
            let w = h
                .queued_estimates
                .get(&t.id)
                .map(|e| format_duration_compact(e.wait_secs))
                .unwrap_or_else(|| "?".to_string());
            lines.push(format!(
                "  · #{} [{} {}] {} ({})",
                t.id,
                t.category,
                t.priority.label(),
                t.display_name(),
                w
            ));
        }
    }
    lines.join("\n")
}

#[cfg(target_os = "linux")]
async fn run_linux_sni(base: &str) -> Result<()> {
    use ksni::TrayService;
    use std::sync::{Arc, Mutex};

    struct AtockTray {
        base: String,
        snapshot: Arc<Mutex<Option<ClusterSnapshot>>>,
    }

    impl ksni::Tray for AtockTray {
        fn icon_name(&self) -> String {
            let guard = self.snapshot.lock().unwrap();
            let Some(ref cluster) = *guard else {
                return "network-offline".into();
            };
            let Some(local) = cluster.hosts.first() else {
                return "emblem-default".into();
            };
            if local.pause.paused {
                "media-playback-pause".into()
            } else if local
                .running
                .iter()
                .any(|t| t.stall.as_ref().is_some_and(|s| s.stalled))
            {
                "dialog-warning".into()
            } else if !local.running.is_empty() {
                "system-run".into()
            } else {
                "emblem-default".into()
            }
        }

        fn title(&self) -> String {
            let guard = self.snapshot.lock().unwrap();
            let Some(ref cluster) = *guard else {
                return "atock".into();
            };
            let Some(local) = cluster.hosts.first() else {
                return "atock".into();
            };
            if local.pause.paused {
                "atock paused".into()
            } else {
                format!("atock {}", format_duration_compact(local.headline_wait_secs))
            }
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            let guard = self.snapshot.lock().unwrap();
            let desc = guard
                .as_ref()
                .map(format_tooltip)
                .unwrap_or_else(|| "connecting to atockd...".into());
            ksni::ToolTip {
                title: self.title(),
                description: desc,
                ..Default::default()
            }
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::*;
            let mut items: Vec<ksni::MenuItem<Self>> = Vec::new();
            let guard = self.snapshot.lock().unwrap();
            if let Some(ref cluster) = *guard {
                for h in &cluster.hosts {
                    let name = h.label.as_deref().unwrap_or(&h.host);
                    let header = if !h.online {
                        format!("{name} — offline")
                    } else if h.pause.paused {
                        format!("{name} — paused")
                    } else {
                        format!(
                            "{name} — next {}",
                            format_duration_compact(h.headline_wait_secs)
                        )
                    };
                    items.push(StandardItem {
                        label: header,
                        enabled: false,
                        ..Default::default()
                    }
                    .into());
                    for t in &h.running {
                        items.push(StandardItem {
                            label: format!("  ▶ #{} [{}] {}", t.id, t.category, t.display_name()),
                            enabled: false,
                            ..Default::default()
                        }
                        .into());
                    }
                    for t in &h.queued {
                        let w = h
                            .queued_estimates
                            .get(&t.id)
                            .map(|e| format_duration_compact(e.wait_secs))
                            .unwrap_or_else(|| "?".into());
                        items.push(StandardItem {
                            label: format!(
                                "  · #{} [{} {}] {} ({w})",
                                t.id,
                                t.category,
                                t.priority.label(),
                                t.display_name()
                            ),
                            enabled: false,
                            ..Default::default()
                        }
                        .into());
                    }
                }
                let paused = cluster
                    .hosts
                    .first()
                    .map(|h| h.pause.paused)
                    .unwrap_or(false);
                items.push(ksni::MenuItem::Separator);
                items.push(StandardItem {
                    label: if paused {
                        "Resume local queue".into()
                    } else {
                        "Pause local queue".into()
                    },
                    activate: Box::new(move |this: &mut Self| {
                        let url = if paused {
                            format!("{}/v1/host/resume", this.base)
                        } else {
                            format!("{}/v1/host/pause", this.base)
                        };
                        let _ = std::thread::spawn(move || {
                            let client = reqwest::blocking::Client::new();
                            let _ = client.post(url).json(&serde_json::json!({})).send();
                        });
                    }),
                    ..Default::default()
                }
                .into());
            }
            items
        }
    }

    let snap = Arc::new(Mutex::new(None));
    let service = TrayService::new(AtockTray {
        base: base.to_string(),
        snapshot: Arc::clone(&snap),
    });
    let handle = service.handle();
    service.spawn();

    let client = reqwest::Client::new();
    let url = format!("{base}/v1/cluster/events");
    loop {
        if let Ok(resp) = client
            .get(&url)
            .header("Accept", "text/event-stream")
            .send()
            .await
        {
            let mut stream = resp.bytes_stream();
            let mut buf = String::new();
            while let Some(chunk) = stream.next().await {
                let Ok(bytes) = chunk else {
                    break;
                };
                buf.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(idx) = buf.find("\n\n") {
                    let frame = buf[..idx].to_string();
                    buf = buf[idx + 2..].to_string();
                    for line in frame.lines() {
                        if let Some(data) = line.strip_prefix("data:") {
                            if let Ok(cluster) = serde_json::from_str::<ClusterSnapshot>(data.trim())
                            {
                                *snap.lock().unwrap() = Some(cluster);
                                handle.update(|_| {});
                            }
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
