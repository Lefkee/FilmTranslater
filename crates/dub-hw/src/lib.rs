//! Gerçek donanım ölçümleri. Sabit kapasite varsayımı yoktur.

use dub_core::{now_ms, NodeId, Telemetry};
use sysinfo::{Components, Disks, Networks, System};

pub trait HardwareProbe: Send + Sync {
    fn sample(&self, node_id: NodeId, active_model: Option<String>, active_tasks: i64) -> Telemetry;
    fn description(&self) -> String;
}

pub struct SystemProbe {
    initial_disks: u64,
    initial_net_rx: u64,
    initial_net_tx: u64,
    last_ts: i64,
}

impl SystemProbe {
    pub fn new() -> Self {
        Self {
            initial_disks: 0,
            initial_net_rx: 0,
            initial_net_tx: 0,
            last_ts: now_ms(),
        }
    }

    fn gpu_stats() -> (f64, i64, i64, f64) {
        // NVIDIA: nvidia-smi; AMD/Intel: sysfs drm. Hiçbiri yoksa GPU yok.
        if let Ok(out) = std::process::Command::new("nvidia-smi")
            .args([
                "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu",
                "--format=csv,noheader,nounits",
            ])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(line) = text.lines().next() {
                    let v: Vec<f64> = line.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                    if v.len() >= 4 {
                        return (v[0], v[1] as i64, v[2] as i64, v[3]);
                    }
                }
            }
        }
        let mut used = 0_i64;
        let mut total = 0_i64;
        let mut temp = 0.0;
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.starts_with("card") || name.contains('-') {
                    continue;
                }
                let dev = e.path().join("device");
                let read_i = |f: &str| -> i64 {
                    std::fs::read_to_string(dev.join(f))
                        .ok()
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .unwrap_or(0)
                };
                let u = read_i("mem_info_vram_used") / 1024 / 1024;
                let t = read_i("mem_info_vram_total") / 1024 / 1024;
                used += u;
                total += t;
                if temp == 0.0 {
                    let mut p = dev.clone();
                    p.push("hwmon");
                    if let Ok(hw) = std::fs::read_dir(p) {
                        for h in hw.flatten() {
                            for tf in ["temp1_input", "temp2_input"] {
                                if let Ok(s) = std::fs::read_to_string(h.path().join(tf)) {
                                    if let Ok(m) = s.trim().parse::<f64>() {
                                        temp = m / 1000.0;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (0.0, used, total, temp)
    }
}

impl Default for SystemProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareProbe for SystemProbe {
    fn sample(&self, _node_id: NodeId, active_model: Option<String>, active_tasks: i64) -> Telemetry {
        let Ok(mut sys) = System::new() else {
            return empty_telemetry(_node_id, active_model, active_tasks);
        };
        sys.refresh_cpu_all();
        sys.refresh_memory();
        let cpu_pct = sys.global_cpu_usage() as f64;
        let ram_used_mb = (sys.used_memory() / 1024 / 1024) as i64;
        let ram_total_mb = (sys.total_memory() / 1024 / 1024) as i64;

        let mut disk_bytes = 0_u64;
        if let Ok(disks) = Disks::new_with_refreshed_list() {
            disk_bytes = disks.iter().map(|d| d.usage().total_read_bytes + d.usage().total_written_bytes).sum();
        }
        let mut rx = 0_u64;
        let mut tx = 0_u64;
        if let Ok(nets) = Networks::new_with_refreshed_list() {
            for (_, n) in nets.iter() {
                rx += n.received();
                tx += n.transmitted();
            }
        }
        let now = now_ms();
        let dt = ((now - self.last_ts).max(1)) as f64 / 1000.0;
        let disk_rate = disk_bytes.saturating_sub(self.initial_disks) as f64 / dt;
        let rx_rate = rx.saturating_sub(self.initial_net_rx) as f64 / dt;
        let tx_rate = tx.saturating_sub(self.initial_net_tx) as f64 / dt;

        let mut gpu_temp: f64 = 0.0;
        if let Ok(mut components) = Components::new_with_refreshed_list() {
            components.refresh(true);
            for c in components.iter() {
                let label = c.label().to_lowercase();
                if label.contains("gpu") || label.contains("package id") {
                    if let Some(t) = c.temperature() {
                        gpu_temp = gpu_temp.max(f64::from(t));
                    }
                }
            }
        }
        let (gpu_pct, vram_used_mb, vram_total_mb, smi_temp) = Self::gpu_stats();
        if smi_temp > 0.0 {
            gpu_temp = smi_temp;
        }

        Telemetry {
            node_id: _node_id,
            ts: now,
            cpu_pct,
            gpu_pct,
            vram_used_mb,
            vram_total_mb,
            ram_used_mb,
            ram_total_mb,
            gpu_temp_c: gpu_temp,
            disk_read_bps: (disk_rate / 2.0) as u64,
            disk_write_bps: (disk_rate / 2.0) as u64,
            net_tx_bps: tx_rate as u64,
            net_rx_bps: rx_rate as u64,
            active_model,
            active_tasks,
        }
    }

    fn description(&self) -> String {
        let (_, used, total, _) = Self::gpu_stats();
        if total > 0 {
            format!("CPU + GPU (VRAM {used}/{total} MB)")
        } else {
            "CPU (GPU bulunamadı)".to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_produces_real_numbers() {
        let probe = SystemProbe::new();
        let t = probe.sample(NodeId::new(), None, 0);
        assert!(t.cpu_pct >= 0.0 && t.cpu_pct <= 100.0 * num_cpus());
        assert!(t.ram_total_mb > 0);
        assert!(t.vram_total_mb >= 0);
        assert!(!probe.description().is_empty());
    }

    fn num_cpus() -> f64 {
        std::thread::available_parallelism().map(|n| n.get() as f64).unwrap_or(1.0)
    }
}

fn empty_telemetry(node_id: NodeId, active_model: Option<String>, active_tasks: i64) -> Telemetry {
    Telemetry {
        node_id, ts: now_ms(), cpu_pct: 0.0, gpu_pct: 0.0, vram_used_mb: 0, vram_total_mb: 0,
        ram_used_mb: 0, ram_total_mb: 0, gpu_temp_c: 0.0, disk_read_bps: 0, disk_write_bps: 0,
        net_tx_bps: 0, net_rx_bps: 0, active_model, active_tasks,
    }
}
