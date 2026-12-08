//! Windows job containment for explicitly launched local development tasks.
#![allow(unsafe_code)]

use std::io;
use std::mem;
use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use winapi::shared::minwindef::{BOOL, DWORD, FALSE, TRUE};
use winapi::um::consoleapi::SetConsoleCtrlHandler;
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::jobapi2::{AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject};
use winapi::um::processthreadsapi::{OpenThread, ResumeThread};
use winapi::um::tlhelp32::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use winapi::um::wincon::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
use winapi::um::winnt::{
    HANDLE, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, THREAD_SUSPEND_RESUME,
};

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub struct Job(Handle);

impl Job {
    pub fn new() -> io::Result<Self> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(Handle(handle));
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0.0,
                JobObjectExtendedLimitInformation,
                (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                mem::size_of_val(&info) as DWORD,
            )
        };
        if ok == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    pub fn start(&self, child: &Child) -> io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0.0, child.as_raw_handle().cast()) } == FALSE {
            return Err(io::Error::last_os_error());
        }
        // The process was created suspended. Attach it before letting its first
        // thread run so a task cannot leave descendants outside the job.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = Handle(snapshot);
        let mut thread: THREADENTRY32 = unsafe { mem::zeroed() };
        thread.dwSize = mem::size_of_val(&thread) as DWORD;
        let mut found = unsafe { Thread32First(snapshot.0, &mut thread) };
        while found != FALSE {
            if thread.th32OwnerProcessID == child.id() {
                let handle =
                    unsafe { OpenThread(THREAD_SUSPEND_RESUME, FALSE, thread.th32ThreadID) };
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let handle = Handle(handle);
                if unsafe { ResumeThread(handle.0) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            thread.dwSize = mem::size_of_val(&thread) as DWORD;
            found = unsafe { Thread32Next(snapshot.0, &mut thread) };
        }
        Err(io::Error::other(
            "No se encontró el hilo inicial de la tarea.",
        ))
    }
}

static CANCELLED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_control(event: DWORD) -> BOOL {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        CANCELLED.store(true, Ordering::SeqCst);
        TRUE
    } else {
        FALSE
    }
}

pub struct Cancel;

impl Cancel {
    pub fn install() -> io::Result<Self> {
        CANCELLED.store(false, Ordering::SeqCst);
        if unsafe { SetConsoleCtrlHandler(Some(on_control), TRUE) } == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }

    pub fn requested() -> bool {
        CANCELLED.load(Ordering::SeqCst)
    }
}

impl Drop for Cancel {
    fn drop(&mut self) {
        unsafe {
            SetConsoleCtrlHandler(Some(on_control), FALSE);
        }
    }
}
