use dub_core::{CapabilitySetting, Node, NodeId, QcMode, Stage, Telemetry, now_ms};
use dub_net::{CoordinatorApi, GrpcCoordinator};
use dub_store::Database;
use dubd::{start_coordinator, DaemonConfig};
use serde_json::json;
use std::collections::BTreeMap;

fn make_node(name: &str, caps: &[&str]) -> Node {
    Node {
        id: NodeId::new(),
        display_name: name.into(),
        role: "worker".into(),
        status: "online".into(),
        address: Some("127.0.0.1:0".into()),
        last_seen_at: Some(now_ms()),
        epoch: 1,
        capabilities: caps
            .iter()
            .map(|c| CapabilitySetting {
                capability: (*c).into(),
                enabled: true,
                max_concurrent: None,
                priority_offset: 0,
                model_overrides: BTreeMap::new(),
                disabled_until: None,
            })
            .collect(),
    }
}

fn telemetry(node_id: NodeId, cpu: f64, gpu: f64, vram_used: i64, vram_total: i64, temp: f64) -> Telemetry {
    Telemetry {
        node_id,
        ts: now_ms(),
        cpu_pct: cpu,
        gpu_pct: gpu,
        vram_used_mb: vram_used,
        vram_total_mb: vram_total,
        ram_used_mb: 2048,
        ram_total_mb: 32768,
        gpu_temp_c: temp,
        disk_read_bps: 0,
        disk_write_bps: 0,
        net_tx_bps: 0,
        net_rx_bps: 0,
        active_model: None,
        active_tasks: 0,
    }
}

#[tokio::test]
async fn five_node_cluster_auth_lease_recovery_and_promotion() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = DaemonConfig::single_node(dir.path().join("coord"), dir.path().join("sidecars"));
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.advertise_addr = "127.0.0.1:0".into();
    cfg.enable_mdns = false;

    let handle = start_coordinator(cfg).await.unwrap();
    let addr = handle.grpc_addr.to_string();

    // 1. Geçersiz belirteç reddedilmeli.
    let bad_client = GrpcCoordinator::connect(&addr, NodeId::new(), Some("wrong-token".into()))
        .await
        .unwrap();
    let bad_node = make_node("Rogue", &["asr"]);
    assert!(bad_client.register_node(&bad_node).await.is_err());

    // 2. Eşleştirme koduyla geçerli belirteç alınmalı ve 5 çalışan bağlanmalı.
    let pair = handle.issue_pairing_code();
    let token = handle.verify_pairing(&pair.code).unwrap();
    let mut workers = Vec::new();
    for i in 0..5 {
        let node = make_node(&format!("Worker-{i}"), &["asr", "diarize", "separate", "gpu", "cpu"]);
        let client = GrpcCoordinator::connect(&addr, node.id, Some(token.clone()))
            .await
            .unwrap();
        let res = client.register_node(&node).await.unwrap();
        assert_eq!(res["accepted"], json!(true));
        assert_eq!(res["epoch"], json!(1));
        workers.push((node, client));
    }

    // 3. Donanım telemetrisi: Worker-0 yoğun/sıcak, Worker-1 boş, Worker-2 yetersiz VRAM.
    let _ = workers[0].1.heartbeat(&telemetry(workers[0].0.id, 95.0, 92.0, 2000, 16000, 82.0), &[]).await.unwrap();
    let _ = workers[1].1.heartbeat(&telemetry(workers[1].0.id, 5.0, 4.0, 500, 24000, 40.0), &[]).await.unwrap();
    let _ = workers[2].1.heartbeat(&telemetry(workers[2].0.id, 10.0, 10.0, 15500, 16000, 45.0), &[]).await.unwrap();
    let _ = workers[3].1.heartbeat(&telemetry(workers[3].0.id, 60.0, 50.0, 4000, 16000, 55.0), &[]).await.unwrap();
    let _ = workers[4].1.heartbeat(&telemetry(workers[4].0.id, 50.0, 45.0, 3000, 16000, 50.0), &[]).await.unwrap();

    // 4. Proje ve görevler oluşturulsun.
    let project = handle.coord.create_project("Dağıtık Test", "en", "tr", QcMode::Balanced).unwrap();
    handle.coord.pipeline.create_media_tasks(project.id, "/tmp/fake.mkv", 120_000).unwrap();
    // MediaProbe'u tamamlayarak Separate görevini hazırla.
    let probe = handle.coord.db.find_task(project.id, Stage::MediaProbe, "project").unwrap().unwrap();
    assert!(handle.coord.claim_for_node(probe.id, &handle.coord.node_id, 1).unwrap());
    handle.coord.complete_task(probe.id, &handle.coord.node_id, 1, json!({"duration_ms": 120000})).await.unwrap();

    // 5. En boş düğüm (Worker-1) Separate görevini almalı; iki düğüm yarışırsa yalnızca biri kazanmalı.
    let sep = handle.coord.db.find_task(project.id, Stage::Separate, "project").unwrap().unwrap();
    let win_a = workers[1].1.claim_task(sep.id, 100).await.unwrap();
    let win_b = workers[3].1.claim_task(sep.id, 101).await.unwrap();
    assert!(win_a);
    assert!(!win_b);

    // 6. Süresi dolmuş kira kurtarılmalı (bağlantısı kesilen çalışan senaryosu).
    handle.coord.db.with(|c| {
        c.execute("UPDATE task_leases SET expires_at = 1 WHERE task_id = ?1", rusqlite::params![sep.id.to_string()])?;
        Ok(())
    }).unwrap();
    assert!(handle.coord.tick().unwrap() >= 1);
    let win_after_recover = workers[4].1.claim_task(sep.id, 200).await.unwrap();
    assert!(win_after_recover);

    // 7. Replikasyon olayları sıralı dönmeli.
    let events = workers[1].1.fetch_events(0, 50).await.unwrap();
    assert!(!events.is_empty());

    // 8. Koordinatör devri epoch'u artırmalı ve SQLite üzerinde kalıcı olmalı.
    let new_epoch = handle.coord.promote_to_coordinator(workers[1].0.id).unwrap();
    assert_eq!(new_epoch, 2);
    let state = handle.coord.state_json().unwrap();
    assert_eq!(state["epoch"], json!(2));

    let db_path = handle.coord.db.path.clone();
    handle.shutdown();

    let reopened = Database::open(&db_path).unwrap();
    assert_eq!(reopened.get_json("cluster_epoch").unwrap().unwrap(), json!(2));
}

#[tokio::test]
async fn single_node_media_probe_extracts_audio_and_updates_progress() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("sample.mkv");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-f", "lavfi", "-i", "color=c=black:s=160x90:d=1",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=1",
            "-shortest",
            clip.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg");
    assert!(status.success());

    let mut cfg = DaemonConfig::single_node(dir.path().join("data"), dir.path().join("sidecars"));
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.advertise_addr = "127.0.0.1:0".into();
    cfg.enable_mdns = false;

    let handle = start_coordinator(cfg).await.unwrap();
    let project = handle
        .coord
        .create_project("Kısa Test", "en", "tr", QcMode::Balanced)
        .unwrap();
    handle.coord.ingest_media(project.id, &clip).await.unwrap();

    // İlerleme anlık görüntüsü ingest hemen ardından gerçek görev sayılarını göstermeli.
    let initial_prog = handle.coord.db.load_progress(project.id).unwrap();
    let probe_stage = initial_prog.stages.iter().find(|s| s.stage == Stage::MediaProbe).unwrap();
    assert_eq!(probe_stage.total_units, 1);

    // Yerel worker MediaProbe görevini otomatik alıp ses çıkarabilmeli.
    let mut probe_done = false;
    for _ in 0..40 {
        if let Some(t) = handle.coord.db.find_task(project.id, Stage::MediaProbe, "project").unwrap() {
            if t.state == dub_core::TaskState::Done {
                probe_done = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    assert!(probe_done, "yerel worker MediaProbe görevini tamamlamalı");

    let extracted = handle.coord.db.get_media_by_kind(project.id, "extracted_audio").unwrap();
    assert!(extracted.is_some(), "extracted_audio medya varlığı oluşturulmalı");
    assert!(std::path::Path::new(&extracted.unwrap().path).exists());

    let updated_prog = handle.coord.db.load_progress(project.id).unwrap();
    let probe_stage = updated_prog.stages.iter().find(|s| s.stage == Stage::MediaProbe).unwrap();
    assert_eq!(probe_stage.done_units, 1);

    // retry_failed_tasks komutu başarısız görevleri sıfırlayabilmeli.
    let probe = handle.coord.db.find_task(project.id, Stage::MediaProbe, "project").unwrap().unwrap();
    handle.coord.db.set_task_error(probe.id, "test hatası", true, 3).unwrap();
    let res = handle.coord.command("retry_failed_tasks", &json!({"project_id": project.id.to_string()})).unwrap();
    assert_eq!(res["retried"], json!(1));
    let retried = handle.coord.db.find_task(project.id, Stage::MediaProbe, "project").unwrap().unwrap();
    assert_eq!(retried.state, dub_core::TaskState::Ready);

    handle.shutdown();
}
