use crate::processes::{self, Report, Sort};
use std::collections::VecDeque;
use std::io;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

pub struct Monitor {
    interval: Duration,
    capacity: usize,
    history: VecDeque<Sample>,
    pub report: Option<Report>,
    pub error: Option<String>,
    pub paused: bool,
    pub memory_first: bool,
    next: Instant,
    worker: Option<Receiver<io::Result<Report>>>,
}

struct Sample {
    timestamp: Instant,
    cpu: Option<f64>,
    memory: Option<f64>,
}

impl Monitor {
    pub fn new(interval: Duration, capacity: usize) -> Self {
        Self {
            interval,
            capacity,
            history: VecDeque::with_capacity(capacity),
            report: None,
            error: None,
            paused: false,
            memory_first: false,
            next: Instant::now(),
            worker: None,
        }
    }

    pub fn refresh(&mut self) {
        self.next = Instant::now();
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn configure(&mut self, interval: Duration, capacity: usize) {
        self.interval = interval;
        self.capacity = capacity.max(1);
        let discard = self.history.len().saturating_sub(self.capacity);
        self.history.drain(..discard);
        self.refresh();
    }

    pub fn samples(&self) -> impl DoubleEndedIterator<Item = (Option<f64>, Option<f64>)> + '_ {
        self.history
            .iter()
            .map(|sample| (sample.cpu, sample.memory))
    }

    fn sort(&self) -> Sort {
        if self.memory_first {
            Sort::Memory
        } else {
            Sort::Cpu
        }
    }

    pub fn change_order(&mut self) {
        self.memory_first = !self.memory_first;
        let sort = self.sort();
        if let Some(report) = &mut self.report {
            sort.order(&mut report.processes);
        }
    }

    pub fn history(&self) -> impl Iterator<Item = (Duration, Option<f64>, Option<f64>)> + '_ {
        self.history
            .iter()
            .rev()
            .map(|sample| (sample.timestamp.elapsed(), sample.cpu, sample.memory))
    }

    pub fn tick(&mut self) -> bool {
        let outcome = self
            .worker
            .as_ref()
            .and_then(|worker| match worker.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("Falló el muestreo.")))
                }
                Err(TryRecvError::Empty) => None,
            });
        let mut changed = outcome.is_some();
        if let Some(result) = outcome {
            self.worker = None;
            match result {
                Ok(mut report) if !self.paused => {
                    self.error = None;
                    if self.history.len() == self.capacity {
                        self.history.pop_front();
                    }
                    self.history.push_back(Sample {
                        timestamp: Instant::now(),
                        cpu: report.system_cpu_percent,
                        memory: report
                            .memory_used_bytes
                            .zip(report.memory_total_bytes)
                            .filter(|&(_, total)| total > 0)
                            .map(|(used, total)| 100.0 * used as f64 / total as f64),
                    });
                    self.sort().order(&mut report.processes);
                    self.report = Some(report);
                }
                Ok(_) => (),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if !self.paused && self.worker.is_none() && Instant::now() >= self.next {
            let (send, receive) = mpsc::channel();
            match std::thread::Builder::new().spawn(move || {
                let _ = send.send(processes::list(
                    Duration::from_millis(250),
                    Sort::Pid,
                    1000,
                    None,
                    false,
                ));
            }) {
                Ok(_) => self.worker = Some(receive),
                Err(error) => {
                    self.error = Some(error.to_string());
                    changed = true;
                }
            }
            self.next = Instant::now() + self.interval;
        }
        changed
    }

    pub fn heading(&self) -> String {
        let state = if self.paused { "En pausa" } else { "En vivo" };
        format!(
            "Windows · {state} · {} s · {}/{} muestras",
            self.interval.as_secs_f64(),
            self.history.len(),
            self.capacity
        )
    }

    pub fn trends(&self) -> [String; 2] {
        let chart = |metric: fn(&Sample) -> Option<f64>| {
            const SCALE: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
            self.history
                .iter()
                .skip(self.history.len().saturating_sub(32))
                .map(|sample| {
                    metric(sample).map_or('·', |value| {
                        SCALE[(value.clamp(0.0, 100.0) * 0.07).round() as usize]
                    })
                })
                .collect::<String>()
        };
        let latest = self.history.back();
        let percent = crate::processes::percent;
        [
            format!(
                "CPU {:>7}  {}",
                percent(latest.and_then(|sample| sample.cpu)),
                chart(|sample| sample.cpu)
            ),
            format!(
                "RAM {:>7}  {}",
                percent(latest.and_then(|sample| sample.memory)),
                chart(|sample| sample.memory)
            ),
        ]
    }
}
