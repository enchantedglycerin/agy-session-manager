//! Native Win32 Toolhelp process inspection (<1ms, zero subprocesses) and clean Antigravity Desktop restart helper.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::config::antigravity_exe_candidates;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
const MAX_PATH_LEN: usize = 260;

#[repr(C)]
struct PROCESSENTRY32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; MAX_PATH_LEN],
}

#[link(name = "Kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
    fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

struct SnapshotGuard(*mut c_void);

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AppProcessStatus {
    pub is_running: bool,
    pub antigravity_pids: Vec<u32>,
    pub language_server_pids: Vec<u32>,
    pub exe_path: Option<String>,
}

pub fn find_antigravity_exe() -> Option<PathBuf> {
    antigravity_exe_candidates()
        .into_iter()
        .find(|p| p.exists() && p.is_file())
}

fn wide_cstr_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Enumerate all running processes in one single native Win32 Toolhelp snapshot (<1ms, locale-independent).
fn scan_antigravity_pids() -> (Vec<u32>, Vec<u32>) {
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return (Vec::new(), Vec::new());
    }
    let _guard = SnapshotGuard(snap);

    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dw_size = size_of::<PROCESSENTRY32W>() as u32;

    let mut agy = Vec::new();
    let mut ls = Vec::new();

    if unsafe { Process32FirstW(snap, &mut entry) } == 0 {
        return (agy, ls);
    }

    loop {
        let name = wide_cstr_to_string(&entry.sz_exe_file);
        if name.eq_ignore_ascii_case("Antigravity.exe") {
            agy.push(entry.th32_process_id);
        } else if name.eq_ignore_ascii_case("language_server.exe") {
            ls.push(entry.th32_process_id);
        }
        if unsafe { Process32NextW(snap, &mut entry) } == 0 {
            break;
        }
    }

    (agy, ls)
}

pub fn get_process_status() -> AppProcessStatus {
    let (agy, ls) = scan_antigravity_pids();
    AppProcessStatus {
        is_running: !agy.is_empty() || !ls.is_empty(),
        antigravity_pids: agy,
        language_server_pids: ls,
        exe_path: find_antigravity_exe().map(|p| p.to_string_lossy().to_string()),
    }
}

pub fn restart_antigravity(wait_exit_sec: u64) -> Result<String, String> {
    let exe = find_antigravity_exe()
        .ok_or_else(|| "Antigravity.exe was not found in standard Windows install paths".to_string())?;

    let status = get_process_status();
    if !status.antigravity_pids.is_empty() {
        let _ = Command::new("taskkill")
            .args(["/IM", "Antigravity.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let deadline = Instant::now() + Duration::from_secs(wait_exit_sec);
        while Instant::now() < deadline {
            if !get_process_status().is_running {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    let cur = get_process_status();
    if !cur.antigravity_pids.is_empty() {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", "Antigravity.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if !cur.language_server_pids.is_empty() {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", "language_server.exe"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if cur.is_running {
        std::thread::sleep(Duration::from_millis(600));
    }

    let mut cmd = Command::new(&exe);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to launch {}: {e}", exe.display()))?;

    Ok(format!("Relaunched {}", exe.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn win64_processentry32w_abi_and_live_snapshot() {
        assert_eq!(size_of::<PROCESSENTRY32W>(), 0x238);
        assert_eq!(offset_of!(PROCESSENTRY32W, dw_size), 0x00);
        assert_eq!(offset_of!(PROCESSENTRY32W, th32_process_id), 0x08);
        assert_eq!(offset_of!(PROCESSENTRY32W, th32_default_heap_id), 0x10);
        assert_eq!(offset_of!(PROCESSENTRY32W, sz_exe_file), 0x2C);

        // Verify live Win32 Toolhelp snapshot locates our own test process PID
        let my_pid = std::process::id();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        assert!(!snap.is_null() && snap != INVALID_HANDLE_VALUE);
        let _guard = SnapshotGuard(snap);
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dw_size = size_of::<PROCESSENTRY32W>() as u32;
        let mut found_self = false;
        if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
            loop {
                if entry.th32_process_id == my_pid {
                    found_self = true;
                    break;
                }
                if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        assert!(found_self, "Win32 Toolhelp snapshot must observe current process PID");
    }
}
