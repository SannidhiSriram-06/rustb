//! Memory monitor: reports this browser's total memory (own process + the WebKit helper
//! processes that render its tabs) every 2s.
use std::{thread, time::Duration};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tao::event_loop::EventLoopProxy;

unsafe extern "C" {
    /// Private libSystem call (used by Activity Monitor): the app on whose behalf `pid` runs.
    /// WebKit's XPC helpers are launched via launchd, so ppid can't be used to find them.
    fn responsibility_get_pid_responsible_for_pid(pid: i32) -> i32;
}

fn responsible_pid(pid: Pid) -> Option<u32> {
    let r = unsafe { responsibility_get_pid_responsible_for_pid(pid.as_u32() as i32) };
    (r > 0).then_some(r as u32)
}

pub fn spawn_monitor<E: Send + 'static>(
    proxy: EventLoopProxy<E>,
    send: impl Fn(&EventLoopProxy<E>, u64) + Send + 'static,
) {
    thread::spawn(move || {
        let Ok(mut sys) = System::new() else { return };
        let me = std::process::id();
        // Helpers are attributed to our *responsible* process: ourselves when launched as an
        // .app, or the parent terminal when run from the command line during development.
        let group = responsible_pid(Pid::from_u32(me)).unwrap_or(me);
        loop {
            sys.refresh_processes(ProcessesToUpdate::All, true);
            // Only count WebKit helpers that belong to *this* app (not Safari's, etc.).
            let total: u64 = sys.processes().iter().filter(|(pid, p)| {
                pid.as_u32() == me
                    || (p.name().to_string_lossy().contains("com.apple.WebKit")
                        && responsible_pid(**pid) == Some(group))
            }).map(|(_, p)| p.memory()).sum();
            send(&proxy, total);
            thread::sleep(Duration::from_secs(2));
        }
    });
}
