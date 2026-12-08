//! Read-only Windows socket and process inventory.
#![allow(unsafe_code)]

use serde::Serialize;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::io;
use std::mem::offset_of;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::path::PathBuf;
use std::ptr;
use winapi::shared::iprtrmib::{
    TCP_TABLE_OWNER_MODULE_ALL, TCP_TABLE_OWNER_MODULE_LISTENER, UDP_TABLE_OWNER_MODULE,
};
use winapi::shared::iprtrmib::{
    TCP_TABLE_OWNER_PID_ALL, TCP_TABLE_OWNER_PID_LISTENER, UDP_TABLE_OWNER_PID,
};
use winapi::shared::tcpmib::{
    MIB_TCP6ROW_OWNER_MODULE, MIB_TCP6TABLE_OWNER_MODULE, MIB_TCPROW_OWNER_MODULE,
    MIB_TCPTABLE_OWNER_MODULE,
};
use winapi::shared::tcpmib::{
    MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
};
use winapi::shared::udpmib::{
    MIB_UDP6ROW_OWNER_MODULE, MIB_UDP6TABLE_OWNER_MODULE, MIB_UDPROW_OWNER_MODULE,
    MIB_UDPTABLE_OWNER_MODULE,
};
use winapi::shared::udpmib::{
    MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
};
use winapi::shared::winerror::{ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use winapi::shared::ws2def::{AF_INET, AF_INET6};
use winapi::um::handleapi::CloseHandle;
use winapi::um::iphlpapi::{GetExtendedTcpTable, GetExtendedUdpTable};
use winapi::um::processthreadsapi::OpenProcess;
use winapi::um::winbase::QueryFullProcessImageNameW;
use winapi::um::winnt::LARGE_INTEGER;
use winapi::um::winnt::PROCESS_QUERY_LIMITED_INFORMATION;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Udp => "UDP",
        }
    }
}

#[derive(Default)]
pub struct Filter {
    pub protocol: Option<Protocol>,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub name: Option<String>,
    pub all: bool,
    pub recent: bool,
}

#[derive(Serialize)]
pub struct Inventory {
    pub endpoints: Vec<Endpoint>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Serialize)]
pub struct Endpoint {
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub state: &'static str,
    pub pid: Option<u32>,
    pub process: Option<Process>,
    pub opened_unix_ms: Option<u64>,
    pub label: Option<String>,
    pub project: Option<crate::port_context::ProjectLabel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker: Option<crate::docker::PublishedPort>,
}

#[derive(Clone, Serialize)]
pub struct Process {
    pub name: Option<String>,
    pub path: Option<PathBuf>,
    pub status: &'static str,
}

impl Endpoint {
    pub fn origin(&self) -> &'static str {
        if self.docker.is_some() {
            "Docker"
        } else if self
            .process
            .as_ref()
            .and_then(|process| process.name.as_deref())
            .is_some_and(|name| {
                [
                    "com.docker.backend.exe",
                    "com.docker.proxy.exe",
                    "docker-proxy.exe",
                    "docker-proxy",
                ]
                .iter()
                .any(|proxy| name.eq_ignore_ascii_case(proxy))
            })
        {
            "Sin verificar"
        } else {
            "Local"
        }
    }

    fn tcp(local: SocketAddr, remote: SocketAddr, state: u32, pid: u32) -> Self {
        Self {
            protocol: Protocol::Tcp,
            local,
            remote: (state != 2 && remote.port() != 0).then_some(remote),
            state: tcp_state(state),
            pid: (pid != 0).then_some(pid),
            process: None,
            opened_unix_ms: None,
            label: None,
            project: None,
            docker: None,
        }
    }

    fn udp(local: SocketAddr, pid: u32) -> Self {
        Self {
            protocol: Protocol::Udp,
            local,
            remote: None,
            state: "BOUND",
            pid: (pid != 0).then_some(pid),
            process: None,
            opened_unix_ms: None,
            label: None,
            project: None,
            docker: None,
        }
    }
}

pub fn list(filter: &Filter) -> Inventory {
    let mut inventory = Inventory {
        endpoints: Vec::new(),
        warnings: Vec::new(),
        notes: Vec::new(),
    };
    let mut extend = |label, result: io::Result<Vec<Endpoint>>| match result {
        Ok(rows) => inventory.endpoints.extend(rows),
        Err(error) => inventory.warnings.push(format!("{label}: {error}")),
    };
    if filter.protocol != Some(Protocol::Udp) {
        let class = if filter.all {
            TCP_TABLE_OWNER_PID_ALL
        } else {
            TCP_TABLE_OWNER_PID_LISTENER
        };
        for (family, label) in [(AF_INET, "TCP IPv4"), (AF_INET6, "TCP IPv6")] {
            // SAFETY: rows passes a writable, aligned table buffer and its declared byte length.
            let query = |buffer, bytes| unsafe {
                GetExtendedTcpTable(buffer, bytes, 0, family as u32, class, 0)
            };
            let result = if family == AF_INET {
                rows::<MIB_TCPROW_OWNER_PID>(offset_of!(MIB_TCPTABLE_OWNER_PID, table), query).map(
                    |rows| {
                        rows.into_iter()
                            .map(|row| {
                                Endpoint::tcp(
                                    v4(row.dwLocalAddr, row.dwLocalPort),
                                    v4(row.dwRemoteAddr, row.dwRemotePort),
                                    row.dwState,
                                    row.dwOwningPid,
                                )
                            })
                            .collect()
                    },
                )
            } else {
                rows::<MIB_TCP6ROW_OWNER_PID>(offset_of!(MIB_TCP6TABLE_OWNER_PID, table), query)
                    .map(|rows| {
                        rows.into_iter()
                            .map(|row| {
                                Endpoint::tcp(
                                    v6(row.ucLocalAddr, row.dwLocalPort, row.dwLocalScopeId),
                                    v6(row.ucRemoteAddr, row.dwRemotePort, row.dwRemoteScopeId),
                                    row.dwState,
                                    row.dwOwningPid,
                                )
                            })
                            .collect()
                    })
            };
            extend(label, result);
        }
    }
    if filter.protocol != Some(Protocol::Tcp) {
        for (family, label) in [(AF_INET, "UDP IPv4"), (AF_INET6, "UDP IPv6")] {
            // SAFETY: rows passes a writable, aligned table buffer and its declared byte length.
            let query = |buffer, bytes| unsafe {
                GetExtendedUdpTable(buffer, bytes, 0, family as u32, UDP_TABLE_OWNER_PID, 0)
            };
            let result = if family == AF_INET {
                rows::<MIB_UDPROW_OWNER_PID>(offset_of!(MIB_UDPTABLE_OWNER_PID, table), query).map(
                    |rows| {
                        rows.into_iter()
                            .map(|row| {
                                Endpoint::udp(v4(row.dwLocalAddr, row.dwLocalPort), row.dwOwningPid)
                            })
                            .collect()
                    },
                )
            } else {
                rows::<MIB_UDP6ROW_OWNER_PID>(offset_of!(MIB_UDP6TABLE_OWNER_PID, table), query)
                    .map(|rows| {
                        rows.into_iter()
                            .map(|row| {
                                Endpoint::udp(
                                    v6(row.ucLocalAddr, row.dwLocalPort, row.dwLocalScopeId),
                                    row.dwOwningPid,
                                )
                            })
                            .collect()
                    })
            };
            extend(label, result);
        }
    }

    inventory.endpoints.retain(|row| {
        filter.port.is_none_or(|port| port == row.local.port())
            && filter.pid.is_none_or(|pid| Some(pid) == row.pid)
    });
    let mut processes = HashMap::new();
    let name = filter.name.as_ref().map(|name| name.to_lowercase());
    inventory.endpoints.retain_mut(|row| {
        row.process = row
            .pid
            .map(|pid| processes.entry(pid).or_insert_with(|| process(pid)).clone());
        name.as_ref().is_none_or(|name| {
            row.process
                .as_ref()
                .and_then(|process| process.name.as_deref())
                .is_some_and(|process_name| process_name.to_lowercase().contains(name))
        })
    });
    if filter.recent && !inventory.endpoints.is_empty() {
        fill_timestamps(&mut inventory, filter);
    }
    inventory.endpoints.sort_unstable_by_key(|row| {
        (
            Reverse(row.opened_unix_ms),
            row.local.port(),
            row.protocol,
            row.local,
            row.pid,
        )
    });
    inventory
}

fn rows<T: Copy>(
    offset: usize,
    query: impl Fn(*mut winapi::ctypes::c_void, *mut u32) -> u32,
) -> io::Result<Vec<T>> {
    const MAX_BYTES: u32 = 64 * 1024 * 1024;
    let mut count_bytes = 0;
    let initial = query(ptr::null_mut(), &mut count_bytes);
    if initial != ERROR_INSUFFICIENT_BUFFER && initial != NO_ERROR {
        return Err(io::Error::from_raw_os_error(initial as i32));
    }
    for _ in 0..4 {
        if count_bytes == 0 {
            return Ok(Vec::new());
        }
        if count_bytes > MAX_BYTES {
            return Err(io::Error::other(
                "La tabla de puertos supera el tamaño máximo",
            ));
        }
        let mut buffer = vec![0u64; (count_bytes as usize).div_ceil(size_of::<u64>())];
        let status = query(buffer.as_mut_ptr().cast(), &mut count_bytes);
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if status != NO_ERROR {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let entries = buffer[0] as u32 as usize;
        let usable = (count_bytes as usize).min(buffer.len() * size_of::<u64>());
        if offset > usable || entries > (usable - offset) / size_of::<T>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Tabla de puertos incompleta",
            ));
        }
        let base = buffer.as_ptr().cast::<u8>();
        return Ok((0..entries)
            .map(|index| {
                // SAFETY: All offsets are in the initialized buffer and every caller
                // supplies its matching Windows row type, made entirely of integers.
                unsafe {
                    base.add(offset + index * size_of::<T>())
                        .cast::<T>()
                        .read_unaligned()
                }
            })
            .collect());
    }
    Err(io::Error::other(
        "La tabla de puertos cambió durante la consulta",
    ))
}

fn process(pid: u32) -> Process {
    let unavailable = |status| Process {
        name: None,
        path: None,
        status,
    };
    // SAFETY: We ask only for metadata. A successful OpenProcess handle is
    // always closed after querying the writable UTF-16 buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return unavailable(process_error());
        }
        let mut buffer = vec![0u16; 32768];
        let mut length = buffer.len() as u32;
        let status = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length);
        let error = (status == 0).then(process_error);
        CloseHandle(handle);
        if let Some(error) = error {
            return unavailable(error);
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize]));
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        Process {
            name,
            path: Some(path),
            status: "available",
        }
    }
}

fn process_error() -> &'static str {
    if io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
        "access_denied"
    } else {
        "unavailable"
    }
}

fn v4(ip: u32, port: u32) -> SocketAddr {
    (Ipv4Addr::from(ip.to_ne_bytes()), u16::from_be(port as u16)).into()
}

fn v6(ip: [u8; 16], port: u32, scope: u32) -> SocketAddr {
    SocketAddrV6::new(
        Ipv6Addr::from(ip),
        u16::from_be(port as u16),
        0,
        u32::from_be(scope),
    )
    .into()
}

fn tcp_state(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTEN",
        3 => "SYN_SENT",
        4 => "SYN_RECEIVED",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT_1",
        7 => "FIN_WAIT_2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

type SocketKey = (Protocol, SocketAddr, Option<SocketAddr>, Option<u32>);

fn socket_key(row: &Endpoint) -> SocketKey {
    (row.protocol, row.local, row.remote, row.pid)
}

fn fill_timestamps(report: &mut Inventory, filter: &Filter) {
    let mut dates = HashMap::new();
    let mut add = |result: io::Result<Vec<(Endpoint, LARGE_INTEGER)>>| {
        if let Ok(rows) = result {
            for (endpoint, raw) in rows {
                if let Some(date) = unix_millis(raw) {
                    dates.insert(socket_key(&endpoint), date);
                }
            }
        }
    };
    if filter.protocol != Some(Protocol::Udp) {
        let class = if filter.all {
            TCP_TABLE_OWNER_MODULE_ALL
        } else {
            TCP_TABLE_OWNER_MODULE_LISTENER
        };
        // SAFETY: rows owns the buffer passed to the Windows API.
        let t4 = |buffer, bytes| unsafe {
            GetExtendedTcpTable(buffer, bytes, 0, AF_INET as u32, class, 0)
        };
        let t6 = |buffer, bytes| unsafe {
            GetExtendedTcpTable(buffer, bytes, 0, AF_INET6 as u32, class, 0)
        };
        add(
            rows::<MIB_TCPROW_OWNER_MODULE>(offset_of!(MIB_TCPTABLE_OWNER_MODULE, table), t4).map(
                |rows| {
                    rows.into_iter()
                        .map(|row| {
                            (
                                Endpoint::tcp(
                                    v4(row.dwLocalAddr, row.dwLocalPort),
                                    v4(row.dwRemoteAddr, row.dwRemotePort),
                                    row.dwState,
                                    row.dwOwningPid,
                                ),
                                row.liCreateTimestamp,
                            )
                        })
                        .collect()
                },
            ),
        );
        add(
            rows::<MIB_TCP6ROW_OWNER_MODULE>(offset_of!(MIB_TCP6TABLE_OWNER_MODULE, table), t6)
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| {
                            (
                                Endpoint::tcp(
                                    v6(row.ucLocalAddr, row.dwLocalPort, row.dwLocalScopeId),
                                    v6(row.ucRemoteAddr, row.dwRemotePort, row.dwRemoteScopeId),
                                    row.dwState,
                                    row.dwOwningPid,
                                ),
                                row.liCreateTimestamp,
                            )
                        })
                        .collect()
                }),
        );
    }
    if filter.protocol != Some(Protocol::Tcp) {
        // SAFETY: rows owns the buffer passed to the Windows API.
        let u4 = |buffer, bytes| unsafe {
            GetExtendedUdpTable(buffer, bytes, 0, AF_INET as u32, UDP_TABLE_OWNER_MODULE, 0)
        };
        let u6 = |buffer, bytes| unsafe {
            GetExtendedUdpTable(buffer, bytes, 0, AF_INET6 as u32, UDP_TABLE_OWNER_MODULE, 0)
        };
        add(
            rows::<MIB_UDPROW_OWNER_MODULE>(offset_of!(MIB_UDPTABLE_OWNER_MODULE, table), u4).map(
                |rows| {
                    rows.into_iter()
                        .map(|row| {
                            (
                                Endpoint::udp(
                                    v4(row.dwLocalAddr, row.dwLocalPort),
                                    row.dwOwningPid,
                                ),
                                row.liCreateTimestamp,
                            )
                        })
                        .collect()
                },
            ),
        );
        add(
            rows::<MIB_UDP6ROW_OWNER_MODULE>(offset_of!(MIB_UDP6TABLE_OWNER_MODULE, table), u6)
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| {
                            (
                                Endpoint::udp(
                                    v6(row.ucLocalAddr, row.dwLocalPort, row.dwLocalScopeId),
                                    row.dwOwningPid,
                                ),
                                row.liCreateTimestamp,
                            )
                        })
                        .collect()
                }),
        );
    }

    for endpoint in &mut report.endpoints {
        endpoint.opened_unix_ms = dates.get(&socket_key(endpoint)).copied();
    }
    if report
        .endpoints
        .iter()
        .any(|row| row.opened_unix_ms.is_none())
    {
        report.notes.push(
            "Windows no devolvió la hora de apertura de algunos sockets; se muestran al final."
                .into(),
        );
    }
}

fn unix_millis(timestamp: LARGE_INTEGER) -> Option<u64> {
    // SAFETY: The initialized LARGE_INTEGER is the FILETIME count supplied by Windows.
    let ticks = u64::try_from(unsafe { *timestamp.QuadPart() }).ok()?;
    let millis = ticks.checked_sub(116_444_736_000_000_000)? / 10_000;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    (u128::from(millis) <= now + 5_000).then_some(millis)
}
