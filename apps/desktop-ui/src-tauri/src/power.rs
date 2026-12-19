// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// power.rs - extended sleep module actions: sleep, hibernate, shutdown.
//
// Distro-agnostic on Linux: systemd is tried first, then loginctl, then the
// kernel /sys/power/state interface, then the pm-utils helpers, then plain
// shutdown/poweroff. Nothing is hard-required; the first working backend wins
// and every failure is collected into the returned error. No service, timer,
// cron entry or scheduled task is created - the action runs once, inline.

use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Sleep,
    Hibernate,
    Shutdown,
}

impl PowerAction {
    pub fn parse(raw: &str) -> PowerAction {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hibernate" | "hibernate_now" => PowerAction::Hibernate,
            "shutdown" | "poweroff" => PowerAction::Shutdown,
            _ => PowerAction::Sleep,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PowerAction::Sleep => "sleep",
            PowerAction::Hibernate => "hibernate",
            PowerAction::Shutdown => "shutdown",
        }
    }
}

/// Run each (program, args) in order until one exits 0. Missing programs and
/// non-zero exits are recorded and the next candidate is tried.
pub fn run_first_available(attempts: &[(&str, &[&str])]) -> Result<String, String> {
    let mut failures = Vec::new();
    for (program, args) in attempts {
        let mut cmd = Command::new(program);
        cmd.args(*args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::hide_console(&mut cmd);
        match cmd.status() {
            Ok(status) if status.success() => return Ok((*program).to_string()),
            Ok(status) => failures.push(format!("{program} exited {}", status)),
            Err(e) => failures.push(format!("{program}: {e}")),
        }
    }
    Err(format!("no power backend succeeded ({})", failures.join("; ")))
}

#[cfg(target_os = "linux")]
fn write_power_state(state: &str) -> Result<(), String> {
    std::fs::write("/sys/power/state", state)
        .map_err(|e| format!("write /sys/power/state={state}: {e}"))
}

/// Execute the requested power transition. Returns the backend name on success.
pub fn perform_power_action(action: PowerAction) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        match action {
            PowerAction::Sleep | PowerAction::Hibernate => {
                let hibernate: u8 = if action == PowerAction::Hibernate { 1 } else { 0 };
                // SetSuspendState(1) hibernates only when hibernation is enabled
                // in Windows power options; otherwise Windows falls back to sleep.
                let status = unsafe {
                    windows_sys::Win32::System::Power::SetSuspendState(hibernate, 0u8, 0u8)
                };
                if status == 0 {
                    return Err(format!(
                        "SetSuspendState returned 0 ({} failed)",
                        action.as_str()
                    ));
                }
                return Ok(format!("SetSuspendState({hibernate})"));
            }
            PowerAction::Shutdown => {
                run_first_available(&[("shutdown", &["/s", "/t", "0"])])
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        match action {
            PowerAction::Sleep => {
                if run_first_available(&[("systemctl", &["suspend"])]).is_ok() {
                    return Ok("systemctl suspend".into());
                }
                if run_first_available(&[("loginctl", &["suspend"])]).is_ok() {
                    return Ok("loginctl suspend".into());
                }
                if write_power_state("mem").is_ok() {
                    return Ok("/sys/power/state=mem".into());
                }
                run_first_available(&[("pm-suspend", &[])])
            }
            PowerAction::Hibernate => {
                if run_first_available(&[("systemctl", &["hibernate"])]).is_ok() {
                    return Ok("systemctl hibernate".into());
                }
                if run_first_available(&[("loginctl", &["hibernate"])]).is_ok() {
                    return Ok("loginctl hibernate".into());
                }
                if write_power_state("disk").is_ok() {
                    return Ok("/sys/power/state=disk".into());
                }
                run_first_available(&[("pm-hibernate", &[])])
            }
            PowerAction::Shutdown => {
                if run_first_available(&[("systemctl", &["poweroff"])]).is_ok() {
                    return Ok("systemctl poweroff".into());
                }
                if run_first_available(&[("loginctl", &["poweroff"])]).is_ok() {
                    return Ok("loginctl poweroff".into());
                }
                if run_first_available(&[("shutdown", &["-h", "now"])]).is_ok() {
                    return Ok("shutdown -h now".into());
                }
                run_first_available(&[("poweroff", &[])])
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        match action {
            PowerAction::Sleep | PowerAction::Hibernate => {
                run_first_available(&[("pmset", &["sleepnow"])])
            }
            PowerAction::Shutdown => run_first_available(&[("shutdown", &["-h", "now"])]),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = action;
        Err("power actions are not implemented on this platform".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_actions_with_sleep_default() {
        assert_eq!(PowerAction::parse("hibernate"), PowerAction::Hibernate);
        assert_eq!(PowerAction::parse(" SHUTDOWN "), PowerAction::Shutdown);
        assert_eq!(PowerAction::parse("sleep"), PowerAction::Sleep);
        assert_eq!(PowerAction::parse("garbage"), PowerAction::Sleep);
        assert_eq!(PowerAction::Hibernate.as_str(), "hibernate");
    }

    #[test]
    fn run_first_available_reports_all_failures() {
        let err = run_first_available(&[("definitely-not-a-real-binary-omni", &[])]).unwrap_err();
        assert!(err.contains("no power backend succeeded"));
        let err2 = run_first_available(&[]).unwrap_err();
        assert!(err2.contains("no power backend succeeded"));
    }
}
