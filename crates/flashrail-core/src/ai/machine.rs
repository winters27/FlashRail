//! Fast, read-only native machine readings for the AI's `system_state` and `list_processes` tools.
//!
//! Nothing here spawns a shell or runs at rest: every reading is a direct Win32 call made only
//! when a tool call asks for it.

use serde::Serialize;

const GIB: f64 = 1_073_741_824.0;
const MIB: f64 = 1_048_576.0;

pub const DEFAULT_PROCESS_LIMIT: usize = 15;
pub const MAX_PROCESS_LIMIT: usize = 30;

/// One local or removable drive's capacity.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DriveReading {
    pub drive: String,
    pub free_gb: f64,
    pub total_gb: f64,
    pub used_percent: f64,
}

/// Physical memory usage on this machine.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryReading {
    pub used_gb: f64,
    pub total_gb: f64,
    pub available_gb: f64,
    pub used_percent: f64,
}

/// Power and battery state; `battery_percent` is omitted on desktops with no battery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PowerReading {
    pub ac_online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_percent: Option<u8>,
    pub charging: bool,
}

/// One attached display's dimensions and primary flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DisplayReading {
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

/// One running process from the ToolHelp snapshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessRow {
    pub name: String,
    pub pid: u32,
    pub memory_mb: Option<f64>,
    pub threads: u32,
}

/// Everything `system_state` adds beyond volume, theme and radios.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MachineSnapshot {
    pub drives: Vec<DriveReading>,
    pub memory: Option<MemoryReading>,
    pub power: Option<PowerReading>,
    pub cpu_cores: usize,
    pub uptime_seconds: u64,
    pub displays: Vec<DisplayReading>,
    pub local_ip: Option<String>,
}

/// Rounds a floating-point reading to one decimal place for compact, readable JSON.
pub(crate) fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn drive_reading(drive: String, free_bytes: u64, total_bytes: u64) -> Option<DriveReading> {
    if total_bytes == 0 {
        return None;
    }
    let used_bytes = total_bytes.saturating_sub(free_bytes);
    Some(DriveReading {
        drive,
        free_gb: round1(free_bytes as f64 / GIB),
        total_gb: round1(total_bytes as f64 / GIB),
        used_percent: round1((used_bytes as f64 / total_bytes as f64) * 100.0),
    })
}

fn memory_reading(total_bytes: u64, available_bytes: u64) -> Option<MemoryReading> {
    if total_bytes == 0 {
        return None;
    }
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    Some(MemoryReading {
        used_gb: round1(used_bytes as f64 / GIB),
        total_gb: round1(total_bytes as f64 / GIB),
        available_gb: round1(available_bytes as f64 / GIB),
        used_percent: round1((used_bytes as f64 / total_bytes as f64) * 100.0),
    })
}

fn power_reading(ac_line_status: u8, battery_flag: u8, battery_life_percent: u8) -> PowerReading {
    let ac_online = ac_line_status == 1;
    let no_battery =
        (battery_flag & 128 != 0) || battery_flag == 255 || battery_life_percent == 255;
    let battery_percent = if no_battery {
        None
    } else {
        Some(battery_life_percent.min(100))
    };
    let charging = !no_battery && (battery_flag & 8 != 0);
    PowerReading {
        ac_online,
        battery_percent,
        charging,
    }
}

/// Takes a synchronous snapshot of drives, RAM, power, CPU count, uptime, displays and local IP.
pub fn snapshot() -> MachineSnapshot {
    let displays = crate::windowing::monitors()
        .into_iter()
        .map(|monitor| DisplayReading {
            width: monitor.full.width,
            height: monitor.full.height,
            primary: monitor.primary,
        })
        .collect();

    MachineSnapshot {
        drives: read_drives(),
        memory: read_memory(),
        power: read_power(),
        cpu_cores: std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1),
        uptime_seconds: read_uptime_seconds(),
        displays,
        local_ip: local_ipv4(),
    }
}

/// Filters, sorts and caps process rows for `list_processes`.
pub fn select_processes(
    mut rows: Vec<ProcessRow>,
    filter: &str,
    sort: &str,
    limit: usize,
) -> Vec<ProcessRow> {
    let needle = filter.trim().to_ascii_lowercase();
    if !needle.is_empty() {
        rows.retain(|row| row.name.to_ascii_lowercase().contains(&needle));
    }

    if sort.trim().eq_ignore_ascii_case("name") {
        rows.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.pid.cmp(&b.pid))
        });
    } else {
        rows.sort_by(|a, b| {
            match (a.memory_mb, b.memory_mb) {
                (Some(am), Some(bm)) => bm.total_cmp(&am),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| b.threads.cmp(&a.threads))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.pid.cmp(&b.pid))
        });
    }

    let cap = if limit == 0 {
        DEFAULT_PROCESS_LIMIT
    } else {
        limit.min(MAX_PROCESS_LIMIT)
    };
    rows.truncate(cap);
    rows
}

/// Best non-loopback IPv4 address for outbound traffic, without sending any packets.
pub fn local_ipv4() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("1.1.1.1:80").ok()?;
    let addr = socket.local_addr().ok()?;
    match addr.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
            Some(ip.to_string())
        }
        _ => None,
    }
}

#[cfg(windows)]
fn read_drives() -> Vec<DriveReading> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    };

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;

    // SAFETY: GetLogicalDrives takes no arguments and returns a bitmask of mounted drive letters.
    let mounted = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();

    for bit in 0..26u32 {
        if mounted & (1 << bit) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();

        // SAFETY: `wide` is a NUL-terminated UTF-16 drive root path live for the call.
        let kind = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }

        let mut free_avail = 0u64;
        let mut total = 0u64;
        // SAFETY: `wide` is NUL-terminated and out-parameters are owned locals.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total),
                None,
            )
        };
        if ok.is_ok() {
            if let Some(reading) = drive_reading(root, free_avail, total) {
                out.push(reading);
            }
        }
    }

    out
}

#[cfg(not(windows))]
fn read_drives() -> Vec<DriveReading> {
    Vec::new()
}

#[cfg(windows)]
fn read_memory() -> Option<MemoryReading> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is initialized to the struct size and `status` is an owned local.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    memory_reading(status.ullTotalPhys, status.ullAvailPhys)
}

#[cfg(not(windows))]
fn read_memory() -> Option<MemoryReading> {
    None
}

#[cfg(windows)]
fn read_power() -> Option<PowerReading> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is an owned local out-parameter.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    Some(power_reading(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
    ))
}

#[cfg(not(windows))]
fn read_power() -> Option<PowerReading> {
    None
}

#[cfg(windows)]
fn read_uptime_seconds() -> u64 {
    // SAFETY: GetTickCount64 takes no arguments and returns milliseconds since system start.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

#[cfg(not(windows))]
fn read_uptime_seconds() -> u64 {
    0
}

/// Enumerates running processes with private working-set MB (or `None` when access is denied).
#[cfg(windows)]
pub fn running_processes() -> Vec<ProcessRow> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let mut out = Vec::new();

    // SAFETY: every handle opened below is closed before returning, and every Win32 struct
    // declares its own byte size before being passed to the API.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);

                let memory_mb = if pid == 0 {
                    None
                } else if let Ok(handle) =
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                {
                    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 {
                        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
                        ..Default::default()
                    };
                    let ok = GetProcessMemoryInfo(
                        handle,
                        &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2
                            as *mut PROCESS_MEMORY_COUNTERS,
                        std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
                    )
                    .is_ok();
                    let _ = CloseHandle(handle);

                    if ok {
                        let bytes = if counters.PrivateWorkingSetSize > 0 {
                            counters.PrivateWorkingSetSize as u64
                        } else {
                            counters.WorkingSetSize as u64
                        };
                        Some(round1(bytes as f64 / MIB))
                    } else {
                        None
                    }
                } else {
                    None
                };

                out.push(ProcessRow {
                    name,
                    pid,
                    memory_mb,
                    threads: entry.cntThreads,
                });

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }

        let _ = CloseHandle(snapshot);
    }

    out
}

#[cfg(not(windows))]
pub fn running_processes() -> Vec<ProcessRow> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_and_memory_readings_compute_gb_and_percent() {
        let drive = drive_reading(
            "C:\\".to_string(),
            100 * 1_073_741_824,
            500 * 1_073_741_824,
        )
        .expect("non-zero drive");
        assert_eq!(drive.drive, "C:\\");
        assert_eq!(drive.free_gb, 100.0);
        assert_eq!(drive.total_gb, 500.0);
        assert_eq!(drive.used_percent, 80.0);
        assert_eq!(drive_reading("D:\\".to_string(), 0, 0), None);

        let mem = memory_reading(32 * 1_073_741_824, 8 * 1_073_741_824).expect("non-zero ram");
        assert_eq!(mem.total_gb, 32.0);
        assert_eq!(mem.available_gb, 8.0);
        assert_eq!(mem.used_gb, 24.0);
        assert_eq!(mem.used_percent, 75.0);
        assert_eq!(memory_reading(0, 0), None);
    }

    #[test]
    fn power_reading_omits_battery_on_desktop_and_reports_laptop_charging() {
        let desktop = power_reading(1, 128, 255);
        assert!(desktop.ac_online);
        assert_eq!(desktop.battery_percent, None);
        assert!(!desktop.charging);
        let serialized = serde_json::to_value(&desktop).expect("serializes");
        assert!(serialized.get("battery_percent").is_none());

        let laptop = power_reading(1, 8, 84);
        assert!(laptop.ac_online);
        assert_eq!(laptop.battery_percent, Some(84));
        assert!(laptop.charging);
        let serialized = serde_json::to_value(&laptop).expect("serializes");
        assert_eq!(serialized["battery_percent"], 84);

        let unplugged = power_reading(0, 1, 62);
        assert!(!unplugged.ac_online);
        assert_eq!(unplugged.battery_percent, Some(62));
        assert!(!unplugged.charging);
    }

    #[test]
    fn select_processes_filters_sorts_and_caps() {
        let rows = vec![
            ProcessRow {
                name: "System".into(),
                pid: 4,
                memory_mb: None,
                threads: 200,
            },
            ProcessRow {
                name: "chrome.exe".into(),
                pid: 100,
                memory_mb: Some(450.5),
                threads: 32,
            },
            ProcessRow {
                name: "Code.exe".into(),
                pid: 200,
                memory_mb: Some(920.2),
                threads: 40,
            },
            ProcessRow {
                name: "chrome.exe".into(),
                pid: 101,
                memory_mb: Some(120.0),
                threads: 14,
            },
        ];

        let by_mem = select_processes(rows.clone(), "", "memory", 15);
        assert_eq!(by_mem.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![200, 100, 101, 4]);

        let by_name = select_processes(rows.clone(), "", "name", 15);
        assert_eq!(by_name.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![100, 101, 200, 4]);

        let filtered = select_processes(rows.clone(), "CHROME", "memory", 15);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].pid, 100);
        assert_eq!(filtered[1].pid, 101);

        let capped = select_processes(rows, "", "memory", 2);
        assert_eq!(capped.len(), 2);
    }

    #[test]
    fn select_processes_clamps_limit_to_max() {
        let rows: Vec<ProcessRow> = (1..=45)
            .map(|pid| ProcessRow {
                name: format!("p{pid}.exe"),
                pid,
                memory_mb: Some(pid as f64),
                threads: 1,
            })
            .collect();

        assert_eq!(select_processes(rows.clone(), "", "memory", 0).len(), DEFAULT_PROCESS_LIMIT);
        assert_eq!(select_processes(rows, "", "memory", 999).len(), MAX_PROCESS_LIMIT);
    }
}
