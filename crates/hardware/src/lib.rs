use nvml_wrapper::Nvml;
use sysinfo::System;
#[derive(Default, Clone)]
pub struct Sample {
    pub cpu: f32,
    pub free_vram: Option<f64>,
    pub used: f64,
    pub total: f64,
    pub gpu: Option<String>,
}
pub fn monitor() -> std::sync::mpsc::Receiver<Sample> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut sys = System::new();
        let nv = Nvml::init().ok();
        let device = nv.as_ref().and_then(|n| n.device_by_index(0).ok());
        sys.refresh_cpu_usage();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            let gib = |n: u64| n as f64 / 1073741824.;
            let gpu = device.as_ref().and_then(|d| {
                let mem = d.memory_info().ok()?;
                Some(format!(
                    "GPU {}%   VRAM {:.1}/{:.1} GiB",
                    d.utilization_rates().ok()?.gpu,
                    gib(mem.used),
                    gib(mem.total)
                ))
            });
            if tx
                .send(Sample {
                    cpu: sys.global_cpu_usage(),
                    free_vram: device
                        .as_ref()
                        .and_then(|d| d.memory_info().ok())
                        .map(|m| gib(m.free)),
                    used: gib(sys.used_memory()),
                    total: gib(sys.total_memory()),
                    gpu,
                })
                .is_err()
            {
                break;
            }
        }
    });
    rx
}
