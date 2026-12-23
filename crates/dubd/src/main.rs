use dubd::{load_or_create_node_id, start_coordinator, start_worker, DaemonConfig, DaemonRole};
use std::path::PathBuf;
use tokio::sync::watch;
use tracing::{error, info};

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "dubd — Local Dub Studio daemon\n\
             Kullanım: dubd [--role coordinator|worker] [--data-dir PATH] [--sidecars-dir PATH]\n\
                            [--bind ADDR] [--advertise ADDR] [--coordinator ADDR]\n\
                            [--name NAME] [--token TOKEN] [--max-concurrent N] [--no-mdns]\n\
                            [--repair-only]"
        );
        return;
    }

    let role = match arg_value(&args, "--role").as_deref() {
        Some("worker") => DaemonRole::Worker,
        _ => DaemonRole::Coordinator,
    };
    let data_dir = arg_value(&args, "--data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".dubstudio"));
    let sidecars_dir = arg_value(&args, "--sidecars-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("sidecars"));
    let bind_addr = arg_value(&args, "--bind").unwrap_or_else(|| "0.0.0.0:50051".into());
    let advertise_addr = arg_value(&args, "--advertise").unwrap_or_else(|| bind_addr.clone());
    let name = arg_value(&args, "--name").unwrap_or_else(|| "Local Dub Node".into());
    let max_concurrent = arg_value(&args, "--max-concurrent")
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);

    if args.iter().any(|a| a == "--repair-only") {
        match dubd::repair_coordinator_data(&data_dir) {
            Ok(ids) => println!("Onarılan proje sayısı: {}", ids.len()),
            Err(e) => {
                error!("veritabanı onarımı başarısız: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let cfg = DaemonConfig {
        node_id: load_or_create_node_id(&data_dir),
        name,
        role: role.clone(),
        data_dir,
        sidecars_dir,
        bind_addr,
        advertise_addr,
        coordinator_addr: arg_value(&args, "--coordinator"),
        cluster_token: arg_value(&args, "--token"),
        max_concurrent,
        enable_mdns: !args.iter().any(|a| a == "--no-mdns"),
    };

    match role {
        DaemonRole::Coordinator => match start_coordinator(cfg).await {
            Ok(handle) => {
                info!("koordinatör dinliyor: {} | eşleştirme kodu: {}", handle.grpc_addr, handle.issue_pairing_code().code);
                let _ = tokio::signal::ctrl_c().await;
                info!("kapatılıyor...");
                handle.shutdown();
            }
            Err(e) => {
                error!("koordinatör başlatılamadı: {e}");
                std::process::exit(1);
            }
        },
        DaemonRole::Worker => {
            let (tx, rx) = watch::channel(false);
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                let _ = tx.send(true);
            });
            if let Err(e) = start_worker(cfg, rx).await {
                error!("çalışan hatası: {e}");
                std::process::exit(1);
            }
        }
    }
}
