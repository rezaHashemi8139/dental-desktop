//! Sets the computer's clock right: the button beside the warning about a wrong clock
//! (src/components/system-clock-warning.tsx). Open to everyone, before a login too, because a wrong
//! clock can keep people from logging in (clock.rs). Only an administrator may change the clock, so
//! the operating system asks for the approval or the password itself.

use std::process::Command;
use std::time::Instant;

use crate::clock;
use crate::message::Message;

const POWERSHELL: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
/// The clock is set to the second on some systems, and setting it takes a moment.
const TOLERANCE_MS: i64 = 5_000;

/// Moves the system clock by `offset_ms` and waits for the administrator's answer.
pub async fn adjust(offset_ms: i64) -> Result<(), Message> {
    let failed = || Message::new("clock.fix.failed");
    let (program, args) = command(std::env::consts::OS, offset_ms).ok_or_else(failed)?;
    let moved_ms = tauri::async_runtime::spawn_blocking(move || {
        let (before, started) = (clock::now_millis(), Instant::now());
        run(program, &args)?;
        Ok::<_, std::io::Error>(clock::now_millis() - before - started.elapsed().as_millis() as i64)
    })
    .await
    .map_err(|_| failed())?
    .map_err(|e| {
        eprintln!("The system clock could not be set: {e}");
        failed()
    })?;
    // The clock itself tells whether it worked, whatever the system's command reported.
    if (moved_ms - offset_ms).abs() > TOLERANCE_MS {
        eprintln!("The system clock moved by {moved_ms} ms instead of {offset_ms} ms");
        return Err(failed());
    }
    Ok(())
}

fn run(program: &str, args: &[String]) -> std::io::Result<()> {
    let mut command = Command::new(program);
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.status().map(|_| ())
}

/// What moves the clock on `os` once an administrator approved it. The offset is applied after the
/// approval, so the time spent waiting for it does not matter.
fn command(os: &str, offset_ms: i64) -> Option<(&'static str, Vec<String>)> {
    let seconds = (offset_ms as f64 / 1000.0).round() as i64;
    let (program, args) = match os {
        "windows" => {
            let set = format!("Set-Date -Adjust ([TimeSpan]::FromMilliseconds({offset_ms}))");
            let elevated = format!(
                "Start-Process -FilePath '{POWERSHELL}' -ArgumentList '-NoProfile -NonInteractive -Command \"{set}\"' \
                 -Verb RunAs -WindowStyle Hidden -Wait"
            );
            (POWERSHELL, vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), elevated])
        }
        "macos" => {
            let set = format!("/bin/date -f %s $(( $(/bin/date +%s) + {seconds} ))");
            ("/usr/bin/osascript", vec!["-e".into(), format!("do shell script \"{set}\" with administrator privileges")])
        }
        "linux" => {
            let set = format!("date -s @$(( $(date +%s) + {seconds} ))");
            ("pkexec", vec!["/bin/sh".into(), "-c".into(), set])
        }
        _ => return None,
    };
    Some((program, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_desktop_system_has_its_command() {
        for (os, moves_by) in [("windows", "FromMilliseconds(-90500)"), ("macos", "+ -91 ))"), ("linux", "+ -91 ))")] {
            let (_, args) = command(os, -90_500).unwrap();
            assert!(args.last().unwrap().contains(moves_by), "{os}: {args:?}");
        }
        assert!(command("android", 1_000).is_none());
    }

    /// PowerShell reads the command as it is meant, without asking anyone or changing the clock.
    #[cfg(windows)]
    #[test]
    fn powershell_understands_the_command() {
        let (program, args) = command("windows", -90_500).unwrap();
        let harmless = args.last().unwrap().replace("-Verb RunAs ", "-PassThru ").replace("Set-Date ", "Set-Date -WhatIf ");
        let before = (clock::now_millis(), Instant::now());
        let output = Command::new(program)
            .args(["-NoProfile", "-NonInteractive", "-Command", &format!("$p = {harmless}; exit $p.ExitCode")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let moved = clock::now_millis() - before.0 - before.1.elapsed().as_millis() as i64;
        assert!(moved.abs() < TOLERANCE_MS);
    }
}
