// SPDX-License-Identifier: GPL-3.0-only
//! A hidden window that takes the focus from the dummy's main window, as one
//! of the title does in QFV. Only for tests that may change the focus.

use std::process::Command;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DispatchMessageW, GetForegroundWindow, IsWindow,
    MSG, PM_REMOVE, PeekMessageW, SetForegroundWindow, WS_POPUP,
};

use crate::option;

pub fn run(main: HWND) {
    let Some(kind) = option("hidden") else { return };
    let main = main as usize;
    // SAFETY: windows of our own.
    unsafe { SetForegroundWindow(main as HWND) };
    if kind == "child" {
        let exe = std::env::current_exe().unwrap();
        let mark = std::env::args().filter(|a| a.starts_with("mark="));
        let child = Command::new(exe).args(mark).arg(format!("hidden-from={main}")).spawn();
        // SAFETY: no pointers. We have the focus and may pass the right on.
        unsafe { AllowSetForegroundWindow(child.unwrap().id()) };
        return;
    }
    let times = kind.parse().unwrap();
    std::thread::spawn(move || take(main, times));
}

/// Whether this process is that child; it returns after its time is over.
pub fn is_child() -> bool {
    let main = option("hidden-from").and_then(|m| m.parse().ok());
    main.map(|main| take(main, 1)).is_some()
}

fn take(main: usize, times: u32) {
    // SAFETY: a window of this thread, and plain queries.
    unsafe {
        let none = std::ptr::null_mut;
        let name = windows_sys::core::w!("STATIC");
        let hidden =
            CreateWindowExW(0, name, name, WS_POPUP, 0, 0, 9, 9, none(), none(), none(), none());
        let begun = Instant::now();
        let (mut taken, mut since) = (0, None);
        while IsWindow(main as HWND) != 0 && begun.elapsed() < Duration::from_secs(60) {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, none(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&m);
            }
            // Only from the main window: another program keeps its focus.
            if GetForegroundWindow() as usize != main {
                since = None;
            } else if taken < times
                && since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(200)
            {
                SetForegroundWindow(hidden);
                if GetForegroundWindow() == hidden {
                    taken += 1;
                    println!("hidden window in front");
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
