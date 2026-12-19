//! Adaptif görev dağıtımı: uygunluk filtresi + gerçek telemetriye dayalı puanlama.

use dub_core::{now_ms, CapabilitySetting, Node, Task, Telemetry};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SchedulerWeights {
    pub fit: f64,
    pub idle: f64,
    pub load: f64,
    pub thermal: f64,
    pub queue: f64,
    pub locality: f64,
    pub priority: f64,
    pub transfer: f64,
    pub aging: f64,
    /// Kullanıcı tarafından yapılandırılabilir termal koruma eşiği (°C).
    pub max_gpu_temp_c: f64,
    /// Kuyruk baskısı normalizasyon ölçeği.
    pub queue_scale: f64,
    /// Yaşlanma bonusunun tam doygunluğa ulaştığı bekleme süresi (ms).
    pub aging_window_ms: f64,
}

impl Default for SchedulerWeights {
    fn default() -> Self {
        Self {
            fit: 3.0,
            idle: 2.0,
            load: 1.5,
            thermal: 1.0,
            queue: 1.5,
            locality: 0.75,
            priority: 1.0,
            transfer: 0.5,
            aging: 1.25,
            max_gpu_temp_c: 88.0,
            queue_scale: 8.0,
            aging_window_ms: 120_000.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub node: Node,
    pub telemetry: Option<Telemetry>,
    pub has_model: bool,
    pub data_local: bool,
    pub transfer_mb: f64,
    pub running_tasks: i64,
}

fn is_toggleable_capability(cap: &str) -> bool {
    matches!(
        cap,
        "asr" | "diarize" | "separate" | "context" | "translate" | "qc" | "tts" | "enhance" | "video_gen" | "videogen" | "sync_mix" | "mux" | "llm"
    )
}

/// Sabit donanım kuralı yok: yalnızca anlık ölçüm, kullanıcı ayarı ve yapılandırılabilir ağırlıklar.
pub fn eligible(c: &Candidate, task: &Task, default_concurrency: i64) -> bool {
    eligible_with_weights(c, task, default_concurrency, &SchedulerWeights::default())
}

pub fn eligible_with_weights(
    c: &Candidate,
    task: &Task,
    default_concurrency: i64,
    weights: &SchedulerWeights,
) -> bool {
    if c.node.status != "online" || c.node.role == "disabled" {
        return false;
    }
    let now = now_ms();
    for cap in &task.required_caps {
        let setting: Option<&CapabilitySetting> = c.node.capabilities.iter().find(|s| &s.capability == cap);
        match setting {
            None => {
                // Kullanıcı tarafından açılıp kapatılabilen görev yetenekleri açıkça tanımlı olmalıdır.
                if is_toggleable_capability(cap) {
                    return false;
                }
            }
            Some(s) => {
                if !s.enabled || s.disabled_until.map(|d| d > now).unwrap_or(false) {
                    return false;
                }
                let limit = s.max_concurrent.unwrap_or(default_concurrency);
                if c.running_tasks >= limit {
                    return false;
                }
            }
        }
    }
    if !c.has_model && task.required_caps.iter().any(|x| matches!(x.as_str(), "asr" | "diarize" | "llm" | "translate" | "context" | "qc" | "tts" | "separate" | "enhance")) {
        return false;
    }
    if let Some(t) = &c.telemetry {
        let free_vram = (t.vram_total_mb - t.vram_used_mb).max(0);
        if free_vram < task.min_vram_mb {
            return false;
        }
        let free_ram = (t.ram_total_mb - t.ram_used_mb).max(0);
        if free_ram < task.min_ram_mb {
            return false;
        }
        if t.gpu_temp_c > weights.max_gpu_temp_c && task.required_caps.iter().any(|x| x == "gpu") {
            return false;
        }
    }
    true
}

pub fn score(c: &Candidate, task: &Task, weights: &SchedulerWeights) -> f64 {
    score_at(c, task, weights, now_ms())
}

pub fn score_at(c: &Candidate, task: &Task, weights: &SchedulerWeights, now: i64) -> f64 {
    let t = c.telemetry.as_ref();
    let cpu_idle = t.map(|x| (100.0 - x.cpu_pct.clamp(0.0, 100.0)) / 100.0).unwrap_or(0.5);
    let gpu_idle = t.map(|x| {
        if x.vram_total_mb > 0 { (100.0 - x.gpu_pct.clamp(0.0, 100.0)) / 100.0 } else { 0.5 }
    }).unwrap_or(0.5);
    let idle = (cpu_idle + gpu_idle) / 2.0;

    let load = t.map(|x| {
        let cpu = x.cpu_pct / 100.0;
        let gpu = if x.vram_total_mb > 0 { x.gpu_pct / 100.0 } else { 0.0 };
        (cpu + gpu) / 2.0
    }).unwrap_or(0.5).clamp(0.0, 1.0);

    let (vram_fit, ram_fit) = t.map(|x| {
        let v = if task.min_vram_mb == 0 { 1.0 } else {
            ((x.vram_total_mb - x.vram_used_mb) as f64 / task.min_vram_mb as f64).clamp(0.0, 2.0) / 2.0
        };
        let r = if task.min_ram_mb == 0 { 1.0 } else {
            ((x.ram_total_mb - x.ram_used_mb) as f64 / task.min_ram_mb as f64).clamp(0.0, 2.0) / 2.0
        };
        (v, r)
    }).unwrap_or((0.5, 0.5));
    let fit = (vram_fit + ram_fit) / 2.0;

    let thermal_denom = weights.max_gpu_temp_c.max(1.0);
    let thermal = t.map(|x| (x.gpu_temp_c / thermal_denom).clamp(0.0, 1.0)).unwrap_or(0.2);
    let queue_denom = weights.queue_scale.max(1.0);
    let queue = if task.required_caps.is_empty() { 0.0 } else { (c.running_tasks as f64 / queue_denom).clamp(0.0, 1.0) };
    let locality = if c.data_local { 1.0 } else { 0.0 };
    let priority_offset = c.node.capabilities.iter()
        .filter(|s| task.required_caps.contains(&s.capability))
        .map(|s| s.priority_offset as f64)
        .sum::<f64>();
    let transfer_cost = (c.transfer_mb / 2048.0).clamp(0.0, 1.0);
    let waited_ms = (now - task.created_at).max(0) as f64;
    let aging_bonus = if weights.aging_window_ms > 0.0 {
        (waited_ms / weights.aging_window_ms).clamp(0.0, 1.0)
    } else {
        0.0
    };

    weights.fit * fit
        + weights.idle * idle
        - weights.load * load
        - weights.thermal * thermal
        - weights.queue * queue
        + weights.locality * locality
        + weights.priority * (task.priority as f64 / 100.0 + priority_offset / 10.0)
        + weights.aging * aging_bonus
        - weights.transfer * transfer_cost
}

pub fn choose(candidates: &[Candidate], task: &Task, weights: &SchedulerWeights, default_concurrency: i64) -> Option<usize> {
    candidates.iter().enumerate()
        .filter(|(_, c)| eligible_with_weights(c, task, default_concurrency, weights))
        .map(|(i, c)| (i, score(c, task, weights)))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_core::{NodeId, ProjectId, Stage, TaskId, TaskState};
    use serde_json::json;

    fn node(name: &str, caps: &[&str], concurrent: Option<i64>) -> Node {
        Node {
            id: NodeId::new(), display_name: name.into(), role: "worker".into(), status: "online".into(),
            address: None, last_seen_at: Some(now_ms()), epoch: 0,
            capabilities: caps.iter().map(|c| CapabilitySetting {
                capability: c.to_string(), enabled: true, max_concurrent: concurrent,
                priority_offset: 0, model_overrides: Default::default(), disabled_until: None,
            }).collect(),
        }
    }

    fn telemetry(cpu: f64, vram_used: i64, vram_total: i64, temp: f64) -> Telemetry {
        Telemetry {
            node_id: NodeId::new(), ts: now_ms(), cpu_pct: cpu, gpu_pct: cpu,
            vram_used_mb: vram_used, vram_total_mb: vram_total, ram_used_mb: 1000, ram_total_mb: 32000,
            gpu_temp_c: temp, disk_read_bps: 0, disk_write_bps: 0, net_tx_bps: 0, net_rx_bps: 0,
            active_model: None, active_tasks: 0,
        }
    }

    fn task(vram: i64, caps: &[&str], priority: i64) -> Task {
        Task {
            id: TaskId::new(), project_id: ProjectId::new(), stage: Stage::Tts, unit_key: "u".into(),
            idempotency_key: "k".into(), state: TaskState::Ready, priority,
            required_caps: caps.iter().map(|s| s.to_string()).collect(),
            min_vram_mb: vram, min_ram_mb: 0, input_artifacts: vec![], output_artifacts: vec![],
            params: json!({}), attempt_count: 0, max_attempts: 3, not_before: 0,
            result: None, error: None, created_at: now_ms(), updated_at: now_ms(),
        }
    }

    #[test]
    fn idle_node_wins_over_busy_node() {
        let busy = Candidate { node: node("busy", &["tts"], None), telemetry: Some(telemetry(95.0, 1000, 8000, 70.0)), has_model: true, data_local: false, transfer_mb: 0.0, running_tasks: 1 };
        let idle = Candidate { node: node("idle", &["tts"], None), telemetry: Some(telemetry(5.0, 500, 8000, 40.0)), has_model: true, data_local: false, transfer_mb: 0.0, running_tasks: 0 };
        let t = task(2000, &["tts"], 0);
        assert_eq!(choose(&[busy, idle], &t, &SchedulerWeights::default(), 4), Some(1));
    }

    #[test]
    fn insufficient_vram_is_excluded() {
        let small = Candidate { node: node("small", &["tts"], None), telemetry: Some(telemetry(1.0, 7000, 8000, 40.0)), has_model: true, data_local: true, transfer_mb: 0.0, running_tasks: 0 };
        let big = Candidate { node: node("big", &["tts"], None), telemetry: Some(telemetry(50.0, 1000, 24000, 55.0)), has_model: true, data_local: false, transfer_mb: 1000.0, running_tasks: 0 };
        let t = task(6000, &["tts"], 0);
        assert_eq!(choose(&[small, big], &t, &SchedulerWeights::default(), 4), Some(1));
    }

    #[test]
    fn disabled_capability_and_concurrency_are_respected() {
        let mut n = node("disabled", &["tts"], Some(1));
        n.capabilities[0].enabled = false;
        let c = Candidate { node: n, telemetry: Some(telemetry(1.0, 0, 8000, 30.0)), has_model: true, data_local: true, transfer_mb: 0.0, running_tasks: 0 };
        assert!(!eligible(&c, &task(0, &["tts"], 0), 4));
        let full = Candidate { node: node("full", &["tts"], Some(1)), telemetry: None, has_model: true, data_local: true, transfer_mb: 0.0, running_tasks: 1 };
        assert!(!eligible(&full, &task(0, &["tts"], 0), 4));
    }

    #[test]
    fn priority_offset_changes_tie_break() {
        let mut n = node("boosted", &["tts"], None);
        n.capabilities[0].priority_offset = 5;
        let boosted = Candidate { node: n, telemetry: Some(telemetry(30.0, 1000, 8000, 50.0)), has_model: true, data_local: false, transfer_mb: 0.0, running_tasks: 0 };
        let plain = Candidate { node: node("plain", &["tts"], None), telemetry: Some(telemetry(30.0, 1000, 8000, 50.0)), has_model: true, data_local: false, transfer_mb: 0.0, running_tasks: 0 };
        assert_eq!(choose(&[plain, boosted], &task(0, &["tts"], 10), &SchedulerWeights::default(), 4), Some(1));
    }

    #[test]
    fn context_and_mux_capabilities_are_independently_gated() {
        let with_ctx = Candidate { node: node("ctx", &["context", "llm"], None), telemetry: Some(telemetry(10.0, 0, 8000, 40.0)), has_model: true, data_local: true, transfer_mb: 0.0, running_tasks: 0 };
        let only_llm = Candidate { node: node("llm", &["llm"], None), telemetry: Some(telemetry(10.0, 0, 8000, 40.0)), has_model: true, data_local: true, transfer_mb: 0.0, running_tasks: 0 };
        let t = task(0, &["context", "llm"], 0);
        assert!(!eligible(&only_llm, &t, 4));
        assert!(eligible(&with_ctx, &t, 4));
        assert_eq!(choose(&[only_llm, with_ctx], &t, &SchedulerWeights::default(), 4), Some(1));
    }

    #[test]
    fn aging_and_configurable_thermal_threshold_work() {
        let c = Candidate { node: node("hot", &["gpu", "tts"], None), telemetry: Some(telemetry(10.0, 0, 8000, 90.0)), has_model: true, data_local: true, transfer_mb: 0.0, running_tasks: 0 };
        let mut weights = SchedulerWeights::default();
        let t_now = task(0, &["gpu", "tts"], 0);
        assert!(!eligible_with_weights(&c, &t_now, 4, &weights));
        weights.max_gpu_temp_c = 95.0;
        assert!(eligible_with_weights(&c, &t_now, 4, &weights));

        let mut old_task = t_now.clone();
        old_task.created_at = t_now.created_at - 120_000;
        let fresh_score = score_at(&c, &t_now, &weights, t_now.created_at);
        let aged_score = score_at(&c, &old_task, &weights, t_now.created_at);
        assert!(aged_score > fresh_score);
    }
}
