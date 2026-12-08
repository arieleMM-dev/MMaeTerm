use mmaeterm_core::processes::{self, Sort};
use std::{error::Error, ffi::OsString, time::Duration};

const HELP: &str = "mmaeterm processes [--pid PID | --tree PID] [--sort cpu|memory|pid] [--sample-ms 100..5000] [--limit 1..1000] [--json]";

pub fn processes(args: &[OsString]) -> Result<i32, Box<dyn Error>> {
    if args == ["--help"] {
        println!("{HELP}");
        return Ok(0);
    }
    let mut pid = None;
    let mut tree = false;
    let mut sort = None;
    let mut sample = None;
    let mut limit = None;
    let mut json = false;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--pid" | "--tree") if pid.is_none() => {
                tree = flag == "--tree";
                let value = args
                    .next()
                    .and_then(|arg| arg.to_str())
                    .ok_or(HELP)?
                    .parse::<u32>()?;
                if value == 0 {
                    return Err("Usa un PID mayor que cero.".into());
                }
                pid = Some(value);
            }
            Some("--sort") if sort.is_none() => {
                sort = Some(match args.next().and_then(|arg| arg.to_str()) {
                    Some("cpu") => Sort::Cpu,
                    Some("memory") => Sort::Memory,
                    Some("pid") => Sort::Pid,
                    _ => return Err(HELP.into()),
                })
            }
            Some("--sample-ms") if sample.is_none() => {
                sample = Some(
                    args.next()
                        .and_then(|arg| arg.to_str())
                        .ok_or(HELP)?
                        .parse::<u64>()?,
                )
            }
            Some("--limit") if limit.is_none() => {
                limit = Some(
                    args.next()
                        .and_then(|arg| arg.to_str())
                        .ok_or(HELP)?
                        .parse::<usize>()?,
                )
            }
            Some("--json") if !json => json = true,
            _ => return Err(HELP.into()),
        }
    }
    let report = processes::list(
        Duration::from_millis(sample.unwrap_or(350)),
        sort.unwrap_or(Sort::Cpu),
        limit.unwrap_or(50),
        pid,
        tree,
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "CPU Windows: {} | memoria: {} / {} | {} procesos · {} sin métricas",
            percent(report.system_cpu_percent),
            memory(report.memory_used_bytes),
            memory(report.memory_total_bytes),
            report.process_count,
            report.inaccessible_count
        );
        println!(
            "{:>7} {:>7} {:>8} {:>11} PROCESO",
            "PID", "PADRE", "CPU", "RAM"
        );
        for item in report.processes {
            println!(
                "{:>7} {:>7} {:>8} {:>11} {}{}",
                item.pid,
                item.parent_pid,
                percent(item.cpu_percent),
                memory(item.working_set_bytes),
                "  ".repeat(item.depth.unwrap_or(0)),
                item.name
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .collect::<String>()
            );
        }
    }
    Ok(0)
}

pub(crate) fn percent(value: Option<f64>) -> String {
    processes::percent(value)
}
pub(crate) fn memory(value: Option<u64>) -> String {
    value.map_or_else(
        || "—".into(),
        |value| format!("{:.0} MiB", value as f64 / 1048576.0),
    )
}
