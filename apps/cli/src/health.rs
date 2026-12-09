use mmaeterm_core::health::{self, Alert, Plan, Report, Tracker};
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

type ResultCode = Result<i32, Box<dyn Error>>;
const HELP: &str = "mmaeterm health init|plan|check [--cwd RUTA] [--json para plan/check]\n\
mmaeterm health wait [--cwd RUTA] [--timeout SEGUNDOS] [--json]\n\
mmaeterm health watch [--cwd RUTA] [--samples N] [--json]\n\
mmaeterm ui health";
const SAMPLE_BUDGET: Duration = Duration::from_secs(5);

pub fn command(args: &[OsString]) -> ResultCode {
    let Some((action, rest)) = args.split_first() else {
        println!("{HELP}");
        return Ok(0);
    };
    let action = action.to_str().ok_or(HELP)?;
    if matches!(action, "--help" | "-h") && rest.is_empty() {
        println!("{HELP}");
        return Ok(0);
    }
    if !matches!(action, "init" | "plan" | "check" | "wait" | "watch") {
        return Err(HELP.into());
    }
    let (mut cwd, mut timeout, mut samples, mut json) = (None, None, None, false);
    let mut args = rest.iter();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--cwd") if cwd.is_none() => {
                cwd = Some(PathBuf::from(
                    args.next().filter(|part| !part.is_empty()).ok_or(HELP)?,
                ))
            }
            Some("--json") if !json && action != "init" => json = true,
            Some("--timeout") if timeout.is_none() && action == "wait" => {
                timeout = Some(number(args.next(), 120)?);
            }
            Some("--samples") if samples.is_none() && action == "watch" => {
                samples = Some(number(args.next(), 10_000)?);
            }
            _ => return Err(HELP.into()),
        }
    }
    let cwd = cwd.map_or_else(std::env::current_dir, Ok)?;
    if action == "init" {
        let path = health::init(&cwd)?;
        println!("Comprobaciones creadas en {}", path.display());
        return Ok(0);
    }
    let plan = Plan::load(&cwd)?;
    if action == "plan" {
        let checks: Vec<_> = plan.checks().collect();
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "interval_ms": plan.interval().as_millis(), "alerts": plan.alerts_enabled(), "checks": checks
                }))?
            );
        } else {
            println!(
                "Salud del proyecto · cada {} ms · alertas {}",
                plan.interval().as_millis(),
                if plan.alerts_enabled() {
                    "activadas"
                } else {
                    "desactivadas"
                }
            );
            for item in checks {
                println!("{} · {} · {}", item.name, item.kind, item.target);
            }
        }
        return Ok(0);
    }
    if action == "check" {
        let report = plan.sample(SAMPLE_BUDGET);
        write_report(&report, &[], json, false)?;
        return Ok(if report.ready() { 0 } else { 2 });
    }
    if action == "wait" {
        let deadline = Instant::now() + Duration::from_secs(timeout.unwrap_or(30));
        loop {
            let report = plan.sample(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(SAMPLE_BUDGET),
            );
            if report.ready() || Instant::now() >= deadline {
                write_report(&report, &[], json, false)?;
                return Ok(if report.ready() { 0 } else { 2 });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let final_budget = Duration::from_millis(180);
            if remaining <= final_budget {
                std::thread::sleep(remaining);
                write_report(&report, &[], json, false)?;
                return Ok(2);
            }
            std::thread::sleep(plan.interval().min(remaining - final_budget));
        }
    }
    let mut tracker = plan.tracker();
    let mut round = 0;
    loop {
        let report = plan.sample(SAMPLE_BUDGET);
        let alerts = tracker.observe(&report);
        write_report(&report, &alerts, json, true)?;
        round += 1;
        if samples == Some(round) {
            return Ok(0);
        }
        std::thread::sleep(plan.interval());
    }
}

fn number(arg: Option<&OsString>, max: u64) -> Result<u64, Box<dyn Error>> {
    arg.and_then(|arg| arg.to_str())
        .and_then(|arg| arg.parse().ok())
        .filter(|count| (1..=max).contains(count))
        .ok_or(HELP.into())
}

fn write_report(report: &Report, alerts: &[Alert], json: bool, stream: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if json {
        let report = serde_json::json!({
            "ready": report.ready(), "observed_unix_ms": report.observed_unix_ms,
            "elapsed_ms": report.elapsed_ms, "checks": report.checks, "alerts": alerts
        });
        if stream {
            serde_json::to_writer(&mut out, &report)?;
        } else {
            serde_json::to_writer_pretty(&mut out, &report)?;
        }
        writeln!(out)?;
    } else {
        writeln!(
            out,
            "{} · {} ms",
            if report.ready() {
                "Proyecto disponible"
            } else {
                "Proyecto con comprobaciones pendientes"
            },
            report.elapsed_ms
        )?;
        for check in &report.checks {
            writeln!(
                out,
                "{} · {} · {}",
                check.item.name,
                check.state.label(),
                check.detail
            )?;
        }
        for alert in alerts {
            writeln!(out, "Aviso · {}", alert.line())?;
        }
    }
    out.flush()
}

pub struct Dashboard {
    plan: Option<Arc<Plan>>,
    tracker: Option<Tracker>,
    pub latest: Option<Report>,
    pub notice: String,
    pub running: bool,
    requested: bool,
    generation: u64,
    worker: Option<(u64, Receiver<Report>)>,
    next: Instant,
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            plan: None,
            tracker: None,
            latest: None,
            notice: String::new(),
            running: false,
            requested: false,
            generation: 0,
            worker: None,
            next: Instant::now(),
        }
    }

    pub fn load(&mut self, cwd: &Path) {
        self.pause();
        self.generation = self.generation.wrapping_add(1);
        self.latest = None;
        match Plan::load(cwd) {
            Ok(plan) => {
                self.tracker = Some(plan.tracker());
                self.plan = Some(Arc::new(plan));
                self.notice.clear();
            }
            Err(error) => {
                self.tracker = None;
                self.plan = None;
                self.notice = error.to_string();
            }
        }
    }

    pub fn plan(&self) -> Option<&Plan> {
        self.plan.as_deref()
    }

    pub fn alerts(&self) -> impl Iterator<Item = &Alert> {
        self.tracker.iter().flat_map(Tracker::alerts)
    }

    pub fn busy(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|(generation, _)| *generation == self.generation)
    }

    pub fn pause(&mut self) {
        self.running = false;
        self.requested = false;
    }

    pub fn request(&mut self) {
        self.requested = self.plan.is_some() && !self.busy();
    }

    pub fn toggle(&mut self) {
        if self.running {
            self.pause();
        } else if self.plan.is_some() {
            self.running = true;
            self.next = Instant::now();
        }
    }

    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        let reply =
            self.worker
                .as_ref()
                .and_then(|(generation, receiver)| match receiver.try_recv() {
                    Ok(report) => Some((*generation, Some(report))),
                    Err(TryRecvError::Disconnected) => Some((*generation, None)),
                    Err(TryRecvError::Empty) => None,
                });
        if let Some((generation, result)) = reply {
            self.worker = None;
            if generation == self.generation {
                let interval = self.plan().map_or(Duration::from_secs(2), Plan::interval);
                self.next = Instant::now() + interval;
                if let Some(report) = result {
                    let alerts = self
                        .tracker
                        .as_mut()
                        .map_or_else(Vec::new, |tracker| tracker.observe(&report));
                    if let Some(alert) = alerts.first() {
                        self.notice = format!("Aviso · {}", alert.line());
                    }
                    self.latest = Some(report);
                } else {
                    self.notice = "La muestra se interrumpió.".into();
                }
                changed = true;
            }
        }
        if (self.requested || self.running && Instant::now() >= self.next)
            && self.worker.is_none()
            && let Some(plan) = self.plan.as_ref().cloned()
        {
            self.requested = false;
            let (send, receive) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = send.send(plan.sample(SAMPLE_BUDGET));
            });
            self.worker = Some((self.generation, receive));
            changed = true;
        }
        changed
    }
}
