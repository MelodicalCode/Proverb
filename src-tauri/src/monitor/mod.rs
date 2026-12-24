use serde::{Deserialize, Serialize};
use std::process::Command;
use std::time::Instant;
use sysinfo::{Disks, Networks, System};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemStats {
    pub cpu_usage: f32,
    pub cpu_cores: usize,
    pub cpu_per_core: Vec<f32>,
    pub cpu_name: String,
    pub memory_used: u64,
    pub memory_total: u64,
    pub memory_speed: Option<u64>,
    pub gpu_name: Option<String>,
    pub gpu_usage: Option<f32>,
    pub gpu_vram_used: Option<u64>,
    pub gpu_vram_total: Option<u64>,
    pub disk_used: u64,
    pub disk_total: u64,
    pub disk_read_bytes: u64,
    pub disk_write_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub net_rx_total: u64,
    pub net_tx_total: u64,
}

struct IoCounters {
    read_bytes: u64,
    write_bytes: u64,
    timestamp: Instant,
}

struct NetCounters {
    rx_bytes: u64,
    tx_bytes: u64,
    timestamp: Instant,
}

pub struct MonitorState {
    io: std::sync::Mutex<IoState>,
    sys: std::sync::Mutex<System>,
}

struct IoState {
    disk: Option<IoCounters>,
    net: Option<NetCounters>,
}

impl MonitorState {
    pub fn new() -> Self {
        Self {
            io: std::sync::Mutex::new(IoState { disk: None, net: None }),
            sys: std::sync::Mutex::new(System::new_all()),
        }
    }
}

fn read_disk_io() -> Option<(u64, u64)> {
    // Cumulative sectors read/written from /proc/diskstats for whole-disk devices
    let content = std::fs::read_to_string("/proc/diskstats").ok()?;
    let mut best: Option<(u64, u64)> = None;
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let name = fields[2];
        let is_scsi = name.starts_with("sd") || name.starts_with("vd") || name.starts_with("xvd");
        let is_nvme = name.starts_with("nvme") && !name.contains('p');
        if !(is_scsi || is_nvme) {
            continue;
        }
        let sectors_read: u64 = fields[5].parse().ok()?;
        let sectors_written: u64 = fields[9].parse().ok()?;
        let total = sectors_read + sectors_written;
        if best.map_or(true, |(b, _)| total > b) {
            best = Some((sectors_read * 512, sectors_written * 512));
        }
    }
    best
}

fn read_gpu_stats() -> Option<(String, f32, u64, u64)> {
    let output = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next()?.trim();
    let parts: Vec<&str> = line.split(", ").collect();
    if parts.len() < 4 {
        return None;
    }
    let name = parts[0].to_string();
    let usage: f32 = parts[1].trim().parse().ok()?;
    let vram_used = parts[2].trim().parse::<u64>().ok()? * 1024 * 1024;
    let vram_total = parts[3].trim().parse::<u64>().ok()? * 1024 * 1024;
    Some((name, usage, vram_used, vram_total))
}

#[tauri::command]
pub async fn get_system_stats(
    state: tauri::State<'_, MonitorState>,
) -> Result<SystemStats, String> {
    // Reuse a persistent System instance so CPU usage is measured as the
    // delta between consecutive refreshes (like top/ps), not since process start.
    let mut sys = state.sys.lock().unwrap();
    sys.refresh_cpu_all();
    // Sample window between refreshes; keep short so the UI feels live
    std::thread::sleep(std::time::Duration::from_millis(100));
    sys.refresh_memory();

    let cpu_usage = sys.global_cpu_usage();
    let cpu_cores = sys.cpus().len();
    let cpu_name = sys
        .cpus()
        .first()
        .map(|c| c.brand().to_string())
        .unwrap_or_else(|| "Unknown".to_string());

    let memory_used = sys.used_memory();
    let memory_total = sys.total_memory();

    let disk = Disks::new_with_refreshed_list();
    let (disk_used, disk_total) = disk
        .iter()
        .find(|d| d.mount_point() == "/")
        .map(|d| (d.total_space() - d.available_space(), d.total_space()))
        .unwrap_or((0, 0));

    let (gpu_name, gpu_usage, gpu_vram_used, gpu_vram_total) = match read_gpu_stats() {
        Some((name, usage, used, total)) => (Some(name), usage, used, total),
        None => (None, 0.0, 0, 0),
    };

    // Disk I/O rates from cumulative counters
    let now = Instant::now();
    let mut st = state.io.lock().unwrap();
    let (disk_read_bytes, disk_write_bytes) = match read_disk_io() {
        Some((r, w)) => match &st.disk {
            Some(prev) => {
                let dt = now.duration_since(prev.timestamp).as_secs_f64().max(0.001);
                let r_rate = r.saturating_sub(prev.read_bytes) as f64 / dt;
                let w_rate = w.saturating_sub(prev.write_bytes) as f64 / dt;
                st.disk = Some(IoCounters { read_bytes: r, write_bytes: w, timestamp: now });
                (r_rate as u64, w_rate as u64)
            }
            None => {
                st.disk = Some(IoCounters { read_bytes: r, write_bytes: w, timestamp: now });
                (0, 0)
            }
        },
        None => (0, 0),
    };

    // Network rates across physical interfaces only (skip loopback, virtual, containers)
    let mut nets = Networks::new_with_refreshed_list();
    let (mut rx, mut tx) = (0u64, 0u64);
    for (name, data) in nets.iter() {
        let lower = name.to_lowercase();
        if lower.starts_with("lo")
            || lower.starts_with("veth")
            || lower.starts_with("docker")
            || lower.starts_with("br-")
            || lower.starts_with("virbr")
            || lower.starts_with("tun")
            || lower.starts_with("tap")
        {
            continue;
        }
        rx += data.received();
        tx += data.transmitted();
    }
    let (net_rx_bytes, net_tx_bytes) = match &st.net {
        Some(prev) => {
            let dt = now.duration_since(prev.timestamp).as_secs_f64().max(0.001);
            let rx_rate = rx.saturating_sub(prev.rx_bytes) as f64 / dt;
            let tx_rate = tx.saturating_sub(prev.tx_bytes) as f64 / dt;
            st.net = Some(NetCounters { rx_bytes: rx, tx_bytes: tx, timestamp: now });
            (rx_rate as u64, tx_rate as u64)
        }
        None => {
            st.net = Some(NetCounters { rx_bytes: rx, tx_bytes: tx, timestamp: now });
            (0, 0)
        }
    };

    let cpu_per_core: Vec<f32> = sys.cpus().iter().map(|c| c.cpu_usage()).collect();

    Ok(SystemStats {
        cpu_usage,
        cpu_cores,
        cpu_per_core,
        cpu_name,
        memory_used,
        memory_total,
        memory_speed: None,
        gpu_usage: gpu_name.as_ref().map(|_| gpu_usage),
        gpu_vram_used: gpu_name.as_ref().map(|_| gpu_vram_used),
        gpu_vram_total: gpu_name.as_ref().map(|_| gpu_vram_total),
        gpu_name,
        disk_used,
        disk_total,
        disk_read_bytes,
        disk_write_bytes,
        net_rx_bytes,
        net_tx_bytes,
        net_rx_total: rx,
        net_tx_total: tx,
    })
}
