use serde::{Deserialize, Serialize};
use sysinfo::System;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemStats {
    pub cpu_usage: f32,
    pub cpu_cores: usize,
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
}

#[tauri::command]
pub async fn get_system_stats() -> Result<SystemStats, String> {
    let mut sys = System::new_all();
    sys.refresh_all();

    let cpu_usage = sys.global_cpu_usage();
    let cpu_cores = sys.cpus().len();
    let cpu_name = sys.cpus().first()
        .map(|c| c.brand().to_string())
        .unwrap_or_else(|| "Unknown".to_string());

    let memory_used = sys.used_memory();
    let memory_total = sys.total_memory();

    let disk = sysinfo::Disks::new_with_refreshed_list();
    let (disk_used, disk_total) = disk.iter()
        .find(|d| d.mount_point() == "/")
        .map(|d| (d.total_space() - d.available_space(), d.total_space()))
        .unwrap_or((0, 0));

    // TODO: GPU monitoring via NVML
    Ok(SystemStats {
        cpu_usage,
        cpu_cores,
        cpu_name,
        memory_used,
        memory_total,
        memory_speed: None,
        gpu_name: None,
        gpu_usage: None,
        gpu_vram_used: None,
        gpu_vram_total: None,
        disk_used,
        disk_total,
    })
}
