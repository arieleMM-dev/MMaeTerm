//! Read-only Windows process counters and process identities.
#![allow(unsafe_code)]

use serde::Serialize;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io;
use std::mem::{size_of, zeroed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winapi::shared::minwindef::{FALSE, FILETIME};
use winapi::shared::winerror::{ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES};
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::processthreadsapi::{
    GetExitCodeProcess, GetProcessTimes, GetSystemTimes, OpenProcess,
};
use winapi::um::psapi::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use winapi::um::sysinfoapi::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use winapi::um::tlhelp32::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use winapi::um::winbase::GetActiveProcessorCount;
use winapi::um::winnt::{HANDLE, PROCESS_QUERY_LIMITED_INFORMATION};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[derive(Clone)]
struct Counters {
    creation: u64,
    cpu: u64,
    observed: Instant,
    memory: Option<(u64, u64)>,
}

struct Entry {
    pid: u32,
    parent: u32,
    name: String,
    counters: Option<Counters>,
}

#[derive(Clone, Serialize)]
pub struct Process {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    // Exact decimal identity, safe to compare in JavaScript.
    pub creation_id: Option<String>,
    pub cpu_percent: Option<f64>,
    pub working_set_bytes: Option<u64>,
    pub private_bytes: Option<u64>,
    pub status: &'static str,
    pub depth: Option<usize>,
}

#[derive(Serialize)]
pub struct Report {
    pub sampled_unix_ms: u64,
    pub interval_ms: u64,
    pub logical_processors: u32,
    pub system_cpu_percent: Option<f64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_used_bytes: Option<u64>,
    pub process_count: usize,
    pub inaccessible_count: usize,
    pub processes: Vec<Process>,
}

#[derive(Clone, Copy)]
pub enum Sort {
    Cpu,
    Memory,
    Pid,
}

pub fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{value:.1}%"))
}

impl Sort {
    pub fn order(self, processes: &mut [Process]) {
        processes.sort_by(|a, b| match self {
            Self::Cpu => b
                .cpu_percent
                .unwrap_or(-1.0)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.0))
                .then(a.pid.cmp(&b.pid)),
            Self::Memory => b
                .working_set_bytes
                .cmp(&a.working_set_bytes)
                .then(a.pid.cmp(&b.pid)),
            Self::Pid => a.pid.cmp(&b.pid),
        });
    }
}

pub fn list(
    interval: Duration,
    sort: Sort,
    limit: usize,
    pid: Option<u32>,
    tree: bool,
) -> io::Result<Report> {
    if !(100..=5000).contains(&interval.as_millis()) || !(1..=1000).contains(&limit) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Muestreo entre 100 y 5000 ms; límite entre 1 y 1000.",
        ));
    }
    let first_system = system_times();
    let first = snapshot()?;
    let start = Instant::now();
    std::thread::sleep(interval);
    let second = snapshot()?;
    let second_system = system_times();
    let elapsed = start.elapsed();
    let processors = unsafe { GetActiveProcessorCount(0xffff) }.max(1);
    let previous: HashMap<_, _> = first
        .into_iter()
        .filter_map(|entry| entry.counters.map(|counters| (entry.pid, counters)))
        .collect();
    let processes: Vec<_> = second
        .into_iter()
        .map(|entry| {
            let current = entry.counters.as_ref();
            let cpu_percent = current.and_then(|current| {
                let previous = previous.get(&entry.pid)?;
                if previous.creation != current.creation {
                    return None;
                }
                let delta = current.cpu.checked_sub(previous.cpu)?;
                let capacity = current
                    .observed
                    .duration_since(previous.observed)
                    .as_secs_f64()
                    * 10_000_000.0
                    * f64::from(processors);
                if capacity == 0.0 {
                    return None;
                }
                Some((delta as f64 * 100.0 / capacity).clamp(0.0, 100.0))
            });
            Process {
                pid: entry.pid,
                parent_pid: entry.parent,
                name: entry.name,
                creation_id: current.map(|counters| counters.creation.to_string()),
                cpu_percent,
                working_set_bytes: current
                    .and_then(|counters| counters.memory.map(|memory| memory.0)),
                private_bytes: current.and_then(|counters| counters.memory.map(|memory| memory.1)),
                status: if current.is_some() {
                    "available"
                } else {
                    "unavailable"
                },
                depth: None,
            }
        })
        .collect();
    let count = processes.len();
    let inaccessible = processes
        .iter()
        .filter(|item| item.status == "unavailable")
        .count();
    let mut selected = if tree {
        descendants(
            &processes,
            pid.ok_or_else(|| io::Error::other("Falta el PID raíz."))?,
        )
    } else {
        let mut selected: Vec<_> = processes
            .into_iter()
            .filter(|item| pid.is_none_or(|pid| item.pid == pid))
            .collect();
        sort.order(&mut selected);
        selected
    };
    selected.truncate(limit);
    let system_cpu_percent = first_system.zip(second_system).and_then(|(first, second)| {
        let total = second.0.checked_sub(first.0)?;
        let idle = second.1.checked_sub(first.1)?;
        (total != 0)
            .then(|| (100.0 * total.saturating_sub(idle) as f64 / total as f64).clamp(0.0, 100.0))
    });
    let memory = system_memory();
    Ok(Report {
        sampled_unix_ms: now_ms(),
        interval_ms: elapsed.as_millis() as u64,
        logical_processors: processors,
        system_cpu_percent,
        memory_total_bytes: memory.map(|value| value.0),
        memory_used_bytes: memory.map(|value| value.1),
        process_count: count,
        inaccessible_count: inaccessible,
        processes: selected,
    })
}

fn descendants(processes: &[Process], root: u32) -> Vec<Process> {
    let by_pid: HashMap<_, _> = processes
        .iter()
        .map(|process| (process.pid, process))
        .collect();
    let Some(process) = by_pid.get(&root) else {
        return Vec::new();
    };
    let mut queue = VecDeque::from([(*process, 0)]);
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    while let Some((parent, depth)) = queue.pop_front() {
        if !seen.insert(parent.pid) {
            continue;
        }
        let mut item = parent.clone();
        item.depth = Some(depth);
        result.push(item);
        if depth >= 64 {
            continue;
        }
        let mut children: Vec<_> = processes.iter().filter(|child| child.parent_pid == parent.pid && child.pid != parent.pid
            // Only link identities for which the parent actually predates the child.
            && child.creation_id.as_ref().zip(parent.creation_id.as_ref()).is_some_and(|(child, parent)| {
                child.parse::<u64>().ok().zip(parent.parse::<u64>().ok()).is_some_and(|(child, parent)| child >= parent)
            })).collect();
        children.sort_by_key(|child| child.pid);
        for child in children {
            queue.push_back((child, depth + 1));
        }
    }
    result
}

pub(crate) fn tracked_pids(roots: &[(u32, &str)]) -> io::Result<BTreeSet<u32>> {
    if roots.is_empty() {
        return Ok(BTreeSet::new());
    }
    let entries = snapshot()?;
    let mut by_pid = HashMap::new();
    let mut children = HashMap::<u32, Vec<(u32, u64)>>::new();
    for entry in entries {
        if let Some(counters) = entry.counters {
            by_pid.insert(entry.pid, counters.creation);
            children
                .entry(entry.parent)
                .or_default()
                .push((entry.pid, counters.creation));
        }
    }
    let mut queue = VecDeque::new();
    for (pid, identity) in roots {
        if let Some(&creation) = by_pid.get(pid)
            && identity.parse() == Ok(creation)
        {
            queue.push_back((*pid, creation));
        }
    }
    let mut result = BTreeSet::new();
    while let Some((pid, creation)) = queue.pop_front() {
        if result.insert(pid)
            && let Some(descendants) = children.get(&pid)
        {
            queue.extend(
                descendants
                    .iter()
                    .copied()
                    .filter(|(_, started)| *started >= creation),
            );
        }
    }
    Ok(result)
}

fn snapshot() -> io::Result<Vec<Entry>> {
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let handle = Handle(handle);
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(handle.0, &mut entry) };
    let mut result = Vec::new();
    while ok != FALSE {
        let length = entry
            .szExeFile
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(entry.szExeFile.len());
        result.push(Entry {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            name: String::from_utf16_lossy(&entry.szExeFile[..length]),
            counters: read_counters(entry.th32ProcessID).ok().flatten(),
        });
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        ok = unsafe { Process32NextW(handle.0, &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    Ok(result)
}

fn read_counters(pid: u32) -> io::Result<Option<Counters>> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let handle = Handle(handle);
    let (mut creation, mut exit, mut kernel, mut user): (FILETIME, FILETIME, FILETIME, FILETIME) =
        unsafe { zeroed() };
    if unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) }
        == FALSE
    {
        return Err(io::Error::last_os_error());
    }
    let mut code = 0;
    if unsafe { GetExitCodeProcess(handle.0, &mut code) } == FALSE {
        return Err(io::Error::last_os_error());
    }
    if code != 259 {
        return Ok(None);
    }
    let mut memory: PROCESS_MEMORY_COUNTERS_EX = unsafe { zeroed() };
    memory.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let has_memory = unsafe {
        GetProcessMemoryInfo(
            handle.0,
            (&mut memory as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            memory.cb,
        )
    } != FALSE;
    Ok(Some(Counters {
        creation: ticks(creation),
        cpu: ticks(kernel).saturating_add(ticks(user)),
        observed: Instant::now(),
        memory: has_memory.then_some((memory.WorkingSetSize as u64, memory.PrivateUsage as u64)),
    }))
}

pub(crate) fn identity(pid: u32) -> io::Result<Option<String>> {
    Ok(read_counters(pid)?.map(|counters| counters.creation.to_string()))
}

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

fn system_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user): (FILETIME, FILETIME, FILETIME) = unsafe { zeroed() };
    (unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != FALSE)
        .then(|| (ticks(kernel).saturating_add(ticks(user)), ticks(idle)))
}

fn system_memory() -> Option<(u64, u64)> {
    let mut info: MEMORYSTATUSEX = unsafe { zeroed() };
    info.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut info) } != FALSE).then(|| {
        (
            info.ullTotalPhys,
            info.ullTotalPhys.saturating_sub(info.ullAvailPhys),
        )
    })
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
