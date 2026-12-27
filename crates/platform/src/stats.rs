//! Processor, memory, graphics, disks, network traffic. Read only while something shows them.
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::IO::DeviceIoControl;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Disk {
    pub letter: char,
    pub label: String,
    pub free: u64,
    pub total: u64,
    /// How much of the time the drive it is on was at work, 0–1.
    pub busy: f32,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Stats {
    /// 0–1.
    pub cpu: f32,
    /// 0–1 overall hardware GPU utilization.
    pub gpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub vram_used: u64,
    pub vram_total: u64,
    pub gpu_name: String,
    pub disks: Vec<Disk>,
    /// Bytes per second.
    pub down: f64,
    pub up: f64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub exe: String,
    pub cpu: f32,
    pub gpu: f32,
    pub memory: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopBy {
    Memory,
    Cpu,
    Gpu,
}

#[derive(Clone, Debug)]
struct GpuAdapter {
    name: String,
    vram_total: u64,
    luid_key: String,
}

struct GpuPdh {
    query: PDH_HQUERY,
    eng_counter: PDH_HCOUNTER,
    mem_counter: PDH_HCOUNTER,
}

impl Drop for GpuPdh {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

impl GpuPdh {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let mut eng_counter = PDH_HCOUNTER::default();
            let mut mem_counter = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, w!(r"\GPU Engine(*)\Utilization Percentage"), 0, &mut eng_counter) != 0
                || PdhAddEnglishCounterW(query, w!(r"\GPU Adapter Memory(*)\Dedicated Usage"), 0, &mut mem_counter) != 0
            {
                let _ = PdhCloseQuery(query);
                return None;
            }
            let _ = PdhCollectQueryData(query);
            Some(Self { query, eng_counter, mem_counter })
        }
    }

    fn read_doubles(&self, counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        let mut buf_bytes = 0u32;
        let mut count = 0u32;
        unsafe {
            let st = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut buf_bytes, &mut count, None);
            if st != PDH_MORE_DATA || buf_bytes == 0 {
                return vec![];
            }
            // Align buffer properly for PDH_FMT_COUNTERVALUE_ITEM_W (contains pointers and u64).
            let words = (buf_bytes as usize).div_ceil(size_of::<u64>());
            let mut buf = vec![0u64; words];
            let ptr = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut buf_bytes, &mut count, Some(ptr)) != 0 {
                return vec![];
            }
            let slice = std::slice::from_raw_parts(ptr, count as usize);
            slice
                .iter()
                .filter_map(|item| {
                    let cs = item.FmtValue.CStatus;
                    if cs != PDH_CSTATUS_VALID_DATA && cs != PDH_CSTATUS_NEW_DATA {
                        return None;
                    }
                    if item.szName.is_null() {
                        return None;
                    }
                    let name = item.szName.to_string().ok()?;
                    let v = item.FmtValue.Anonymous.doubleValue;
                    v.is_finite().then_some((name, v))
                })
                .collect()
        }
    }

    fn read_large(&self, counter: PDH_HCOUNTER) -> Vec<(String, i64)> {
        let mut buf_bytes = 0u32;
        let mut count = 0u32;
        unsafe {
            let st = PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut buf_bytes, &mut count, None);
            if st != PDH_MORE_DATA || buf_bytes == 0 {
                return vec![];
            }
            let words = (buf_bytes as usize).div_ceil(size_of::<u64>());
            let mut buf = vec![0u64; words];
            let ptr = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut buf_bytes, &mut count, Some(ptr)) != 0 {
                return vec![];
            }
            let slice = std::slice::from_raw_parts(ptr, count as usize);
            slice
                .iter()
                .filter_map(|item| {
                    let cs = item.FmtValue.CStatus;
                    if cs != PDH_CSTATUS_VALID_DATA && cs != PDH_CSTATUS_NEW_DATA {
                        return None;
                    }
                    if item.szName.is_null() {
                        return None;
                    }
                    let name = item.szName.to_string().ok()?;
                    Some((name, item.FmtValue.Anonymous.largeValue))
                })
                .collect()
        }
    }
}

#[derive(Default)]
struct GpuSampler {
    adapter: Option<Option<GpuAdapter>>,
    pdh: Option<GpuPdh>,
    per_pid: HashMap<u32, f32>,
}

impl GpuSampler {
    fn adapter(&mut self) -> Option<&GpuAdapter> {
        self.adapter.get_or_insert_with(discover_gpu).as_ref()
    }

    fn sample(&mut self, active: bool) -> (f32, u64, u64, String) {
        if !active {
            // Release PDH handles completely while nothing shows GPU metrics.
            self.pdh = None;
            self.per_pid.clear();
            return (0.0, 0, 0, String::new());
        }
        let Some(adapter) = self.adapter().cloned() else {
            return (0.0, 0, 0, String::new());
        };
        if self.pdh.is_none() {
            self.pdh = GpuPdh::open();
            self.per_pid.clear();
            return (0.0, 0, adapter.vram_total, adapter.name);
        }
        let Some(pdh) = &self.pdh else {
            return (0.0, 0, adapter.vram_total, adapter.name);
        };
        unsafe {
            if PdhCollectQueryData(pdh.query) != 0 {
                return (0.0, 0, adapter.vram_total, adapter.name);
            }
        }
        let eng_raw = pdh.read_doubles(pdh.eng_counter);
        let mem_raw = pdh.read_large(pdh.mem_counter);
        let eng_refs: Vec<(&str, f64)> = eng_raw.iter().map(|(s, v)| (s.as_str(), *v)).collect();
        let mem_refs: Vec<(&str, i64)> = mem_raw.iter().map(|(s, v)| (s.as_str(), *v)).collect();
        let (gpu, per_pid) = aggregate_gpu_engines(&eng_refs, &adapter.luid_key);
        let vram_used = aggregate_vram(&mem_refs, &adapter.luid_key);
        self.per_pid = per_pid;
        (gpu, vram_used, adapter.vram_total, adapter.name)
    }
}

fn discover_gpu() -> Option<GpuAdapter> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<GpuAdapter> = None;
        let mut fallback: Option<GpuAdapter> = None;
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let cand = GpuAdapter {
                name: crate::util::text(&desc.Description),
                vram_total: desc.DedicatedVideoMemory as u64,
                luid_key: format!("luid_0x{:08x}_0x{:08x}", desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart),
            };
            if cand.vram_total > 0 {
                if best.as_ref().is_none_or(|b| cand.vram_total > b.vram_total) {
                    best = Some(cand);
                }
            } else if fallback.is_none() {
                fallback = Some(cand);
            }
        }
        best.or(fallback)
    }
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_ascii_lowercase().contains(needle_lower)
}

/// Pure aggregation over `\GPU Engine(*)\Utilization Percentage` samples for one adapter LUID.
/// Returns `(overall_utilization_0_to_1, per_pid_utilization_0_to_1)`.
fn aggregate_gpu_engines(items: &[(&str, f64)], luid_key: &str) -> (f32, HashMap<u32, f32>) {
    let luid_lower = luid_key.to_ascii_lowercase();
    let mut by_engine: HashMap<String, f64> = HashMap::new();
    let mut by_pid_engine: HashMap<(u32, String), f64> = HashMap::new();
    for &(name, val) in items {
        if val <= 0.0 || !val.is_finite() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !lower.contains(&luid_lower) {
            continue;
        }
        let Some(pos) = lower.find("phys_") else { continue };
        let engine = lower[pos..].to_string();
        *by_engine.entry(engine.clone()).or_insert(0.0) += val;
        if let Some(rest) = lower.strip_prefix("pid_") {
            if let Some((pid_s, _)) = rest.split_once('_') {
                if let Ok(pid) = pid_s.parse::<u32>() {
                    *by_pid_engine.entry((pid, engine)).or_insert(0.0) += val;
                }
            }
        }
    }
    let total = (by_engine.values().copied().fold(0.0f64, f64::max) / 100.0).clamp(0.0, 1.0) as f32;
    let mut per_pid: HashMap<u32, f32> = HashMap::new();
    for ((pid, _), sum) in by_pid_engine {
        let u = (sum / 100.0).clamp(0.0, 1.0) as f32;
        per_pid.entry(pid).and_modify(|e| *e = e.max(u)).or_insert(u);
    }
    (total, per_pid)
}

/// Pure aggregation over `\GPU Adapter Memory(*)\Dedicated Usage` samples for one adapter LUID.
fn aggregate_vram(items: &[(&str, i64)], luid_key: &str) -> u64 {
    let luid_lower = luid_key.to_ascii_lowercase();
    let mut total = 0u64;
    for &(name, val) in items {
        if val > 0 && contains_ci(name, &luid_lower) {
            total = total.saturating_add(val as u64);
        }
    }
    total
}

#[derive(Default)]
pub struct Sampler {
    cpu: (u64, u64),
    net: Option<(u64, u64, Instant)>,
    /// Idle time and clock of each drive, by its number.
    drives: HashMap<u32, (i64, i64)>,
    /// `(creation_time, kernel + user)` per PID for `top()`.
    per_process: HashMap<u32, (u64, u64)>,
    process_total: u64,
    top_at: Option<Instant>,
    gpu: GpuSampler,
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}
fn cpu_times() -> (u64, u64) {
    let (mut i, mut k, mut u) = Default::default();
    unsafe {
        let _ = GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u));
    }
    // Kernel time includes idle time.
    (ft(i), ft(k) + ft(u))
}

impl Sampler {
    pub fn sample(&mut self, disks: bool, disk_activity: bool, want_gpu: bool) -> Stats {
        let (idle, total) = cpu_times();
        let (di, dt) = (idle.saturating_sub(self.cpu.0), total.saturating_sub(self.cpu.1));
        let first = self.cpu.1 == 0;
        self.cpu = (idle, total);
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe {
            let _ = GlobalMemoryStatusEx(&mut m);
        }
        let (gpu, vram_used, vram_total, gpu_name) = self.gpu.sample(want_gpu);
        let (rx, tx) = traffic();
        let now = Instant::now();
        let (mut down, mut up) = (0.0, 0.0);
        if let Some((r0, t0, at)) = self.net {
            let s = (now - at).as_secs_f64().max(0.001);
            (down, up) = (rx.saturating_sub(r0) as f64 / s, tx.saturating_sub(t0) as f64 / s);
        }
        self.net = Some((rx, tx, now));
        let mut list = if disks { self::disks() } else { vec![] };
        if disk_activity && !list.is_empty() {
            self.activity(&mut list);
        } else {
            self.drives.clear();
        }
        Stats {
            cpu: if first || dt == 0 { 0.0 } else { 1.0 - di as f32 / dt as f32 },
            gpu,
            mem_used: m.ullTotalPhys - m.ullAvailPhys,
            mem_total: m.ullTotalPhys,
            vram_used,
            vram_total,
            gpu_name,
            disks: list,
            down,
            up,
        }
    }

    /// Partitions of one drive share its activity, as in Task Manager.
    fn activity(&mut self, disks: &mut [Disk]) {
        let mut seen = HashMap::new();
        for d in disks {
            let Some(n) = drive(d.letter) else { continue };
            let Some(now) = seen.get(&n).copied().or_else(|| drive_times(n)) else { continue };
            seen.insert(n, now);
            d.busy = self.drives.get(&n).map_or(0.0, |was| busy(*was, now));
        }
        self.drives = seen;
    }

    /// Drop cached per-process timings so reopening the widget starts fresh.
    pub fn clear_top(&mut self) {
        self.per_process.clear();
        self.process_total = 0;
        self.top_at = None;
    }

    /// The hungriest programs, processes of one program added together.
    pub fn top(&mut self, n: usize, by: TopBy) -> Vec<Process> {
        let now = Instant::now();
        // When the widget was closed (e.g. with no stats island on the bar), old deltas are stale.
        if self.top_at.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(5)) {
            self.clear_top();
        }
        let mut by_exe: HashMap<String, (f32, f32, u64)> = HashMap::new();
        let mut seen = HashMap::with_capacity(self.per_process.len());
        let (_, total) = cpu_times();
        let dt = total.saturating_sub(self.process_total).max(1);
        let mut buf = [0u16; 1024];
        unsafe {
            let Ok(s) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return vec![] };
            let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(s, &mut e).is_ok();
            while more {
                let pid = e.th32ProcessID;
                if let Some(p) = (pid > 4).then(|| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()).flatten() {
                    let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
                    let _ = GetProcessMemoryInfo(p, &mut c as *mut _ as _, size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32);
                    let (mut a, mut b, mut k, mut u) = Default::default();
                    let _ = GetProcessTimes(p, &mut a, &mut b, &mut k, &mut u);
                    let mut len = buf.len() as u32;
                    let exe = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).map(|_| String::from_utf16_lossy(&buf[..len as usize])).unwrap_or_default();
                    let _ = CloseHandle(p);
                    let (created, used) = (ft(a), ft(k) + ft(u));
                    let cpu = process_cpu(self.per_process.get(&pid).copied(), created, used, dt);
                    let gpu = self.gpu.per_pid.get(&pid).copied().unwrap_or(0.0);
                    seen.insert(pid, (created, used));
                    if !exe.is_empty() {
                        let entry = by_exe.entry(exe).or_insert((0.0, 0.0, 0));
                        entry.0 += cpu;
                        entry.1 = (entry.1 + gpu).min(1.0);
                        entry.2 += c.PrivateUsage as u64;
                    }
                }
                more = Process32NextW(s, &mut e).is_ok();
            }
            let _ = CloseHandle(s);
        }
        self.per_process = seen;
        self.process_total = total;
        self.top_at = Some(now);
        let mut out: Vec<Process> = by_exe.into_iter().map(|(exe, (cpu, gpu, memory))| Process { exe, cpu, gpu, memory }).collect();
        match by {
            TopBy::Memory => out.sort_by_key(|p| std::cmp::Reverse(p.memory)),
            TopBy::Cpu => out.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory))),
            TopBy::Gpu => out.sort_by(|a, b| b.gpu.total_cmp(&a.gpu).then(b.memory.cmp(&a.memory))),
        }
        out.truncate(n);
        out
    }
}

fn process_cpu(old: Option<(u64, u64)>, created: u64, used: u64, dt: u64) -> f32 {
    match old {
        // Ignore a reused PID so a new process does not inherit an old one's CPU delta.
        Some((old_created, old_used)) if old_created == created && dt > 0 => used.saturating_sub(old_used) as f32 / dt as f32,
        _ => 0.0,
    }
}

fn traffic() -> (u64, u64) {
    unsafe {
        // Only the interface that leads to the internet; virtual ones would count twice.
        let mut i = 0u32;
        if GetBestInterface(u32::from_le_bytes([1, 1, 1, 1]), &mut i) != 0 {
            return (0, 0);
        }
        let mut row = MIB_IF_ROW2 { InterfaceIndex: i, ..Default::default() };
        if GetIfEntry2(&mut row).is_err() {
            return (0, 0);
        }
        (row.InOctets, row.OutOctets)
    }
}

/// The part of the time between two readings of (idle time, clock) that was not idle.
fn busy(was: (i64, i64), now: (i64, i64)) -> f32 {
    let (idle, time) = (now.0 - was.0, now.1 - was.1);
    if time <= 0 {
        return 0.0;
    }
    (1.0 - idle as f64 / time as f64).clamp(0.0, 1.0) as f32
}
/// Ask a drive something that needs no rights and does not wake it up.
fn ask<T: Default>(path: &str, code: u32) -> Option<T> {
    unsafe {
        let h = CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()?;
        let (mut out, mut n) = (T::default(), 0u32);
        let done = DeviceIoControl(h, code, None, 0, Some(&mut out as *mut T as _), size_of::<T>() as u32, Some(&mut n), None);
        let _ = CloseHandle(h);
        done.ok().map(|_| out)
    }
}
/// The number of the drive a letter is on. A volume over several drives has none.
fn drive(letter: char) -> Option<u32> {
    ask::<STORAGE_DEVICE_NUMBER>(&format!(r"\\.\{letter}:"), IOCTL_STORAGE_GET_DEVICE_NUMBER).map(|d| d.DeviceNumber)
}
fn drive_times(n: u32) -> Option<(i64, i64)> {
    ask::<DISK_PERFORMANCE>(&format!(r"\\.\PhysicalDrive{n}"), IOCTL_DISK_PERFORMANCE).map(|p| (p.IdleTime, p.QueryTime))
}

/// The letters of the disks that are built in, or behave like it.
pub(crate) fn fixed() -> Vec<char> {
    const FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    let letters = (0..26u32).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char);
    letters.filter(|l| unsafe { GetDriveTypeW(&HSTRING::from(format!("{l}:\\"))) == FIXED }).collect()
}
pub fn disks() -> Vec<Disk> {
    fixed()
        .into_iter()
        .filter_map(|letter| unsafe {
            let root = HSTRING::from(format!("{letter}:\\"));
            let (mut free, mut total) = (0u64, 0u64);
            GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None).ok()?;
            let mut b = [0u16; 64];
            let _ = GetVolumeInformationW(&root, Some(&mut b), None, None, None, None);
            (total > 0).then(|| Disk { letter, label: crate::util::text(&b), free, total, busy: 0.0 })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_engine_aggregation_filters_luid_and_picks_busiest_engine() {
        let luid = "luid_0x00000000_0x00012486";
        let samples = [
            ("pid_100_luid_0x00000000_0x00012486_phys_0_eng_0_engtype_3D", 18.5),
            ("pid_200_luid_0x00000000_0x00012486_phys_0_eng_0_engtype_3d", 24.0),
            ("pid_100_luid_0x00000000_0x00012486_phys_0_eng_2_engtype_videodecode", 30.0),
            ("pid_200_luid_0x00000000_0x00012486_phys_0_eng_4_engtype_copy", 5.0),
            // Different adapter must be ignored.
            ("pid_300_luid_0x00000000_0x00014fcd_phys_0_eng_0_engtype_3d", 95.0),
            // Invalid / negative values must be ignored.
            ("pid_400_luid_0x00000000_0x00012486_phys_0_eng_0_engtype_3d", -1.0),
            ("pid_400_luid_0x00000000_0x00012486_phys_0_eng_0_engtype_3d", f64::NAN),
        ];
        let (total, per_pid) = aggregate_gpu_engines(&samples, luid);
        assert!((total - 0.425).abs() < 0.001, "expected 0.425, got {total}");
        assert!((per_pid[&100] - 0.30).abs() < 0.001);
        assert!((per_pid[&200] - 0.24).abs() < 0.001);
        assert!(!per_pid.contains_key(&300));
        assert!(!per_pid.contains_key(&400));
    }

    #[test]
    fn gpu_engine_aggregation_clamps_above_hundred_percent() {
        let samples = [("pid_1_luid_0x00000000_0x0001_phys_0_eng_0_engtype_3d", 70.0), ("pid_2_luid_0x00000000_0x0001_phys_0_eng_0_engtype_3d", 60.0)];
        let (total, _) = aggregate_gpu_engines(&samples, "luid_0x00000000_0x0001");
        assert_eq!(total, 1.0);
    }

    #[test]
    fn vram_aggregation_filters_luid_and_ignores_negatives() {
        let luid = "luid_0x00000000_0x00012486";
        let samples = [
            ("luid_0x00000000_0x00012486_phys_0", 2_000_000_000),
            ("LUID_0x00000000_0x00012486_phys_1", 500_000_000),
            ("luid_0x00000000_0x00014fcd_phys_0", 900_000_000),
            ("luid_0x00000000_0x00012486_phys_2", -42),
        ];
        assert_eq!(aggregate_vram(&samples, luid), 2_500_000_000);
    }

    #[test]
    fn activity_is_the_time_not_idle() {
        assert_eq!(busy((0, 0), (75, 100)), 0.25);
        assert_eq!(busy((50, 100), (50, 200)), 1.0);
        // The two clocks are not read at the very same moment.
        assert_eq!(busy((0, 0), (101, 100)), 0.0);
        assert_eq!(busy((10, 100), (10, 100)), 0.0);
        // After a drive was taken out and another has its number.
        assert_eq!(busy((500, 900), (1, 2)), 0.0);
    }
    #[test]
    fn process_cpu_ignores_reused_pids_and_clears_state() {
        assert_eq!(process_cpu(None, 10, 50, 100), 0.0);
        assert_eq!(process_cpu(Some((10, 20)), 10, 45, 100), 0.25);
        assert_eq!(process_cpu(Some((10, 20)), 99, 45, 100), 0.0);
        let mut s = Sampler { process_total: 123, top_at: Some(Instant::now()), ..Default::default() };
        s.per_process.insert(42, (10, 20));
        s.clear_top();
        assert!(s.per_process.is_empty());
        assert_eq!(s.process_total, 0);
        assert!(s.top_at.is_none());
    }
    #[test]
    fn sample_skips_disks_and_clears_drive_history_when_unused() {
        let mut s = Sampler::default();
        s.drives.insert(0, (10, 20));
        let out = s.sample(false, false, false);
        assert!(out.disks.is_empty());
        assert!(s.drives.is_empty());
    }
}
