use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use serde_json::Value;
use zbus::interface;
use zbus::message::Header;

const CONFIG_PATH: &str = "/etc/rpm-ostreed.conf";
const TIMER_UNIT: &str = "rpm-ostreed-automatic.timer";
const POLICIES: [&str; 4] = ["none", "check", "stage", "apply"];
const DBUS_NAME: &str = "org.siriusos.Castor.Helper";
const DBUS_PATH: &str = "/org/siriusos/Castor/Helper";
const POLKIT_ACTION: &str = "org.siriusos.Castor.manage-updates";

fn main() {
    if let Err(error) = run() {
        eprintln!("castor-helper: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();

    match arguments.first().map(String::as_str) {
        Some("--version") => {
            println!("castor-helper {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help") => {
            print_help();
            Ok(())
        }
        Some("--dbus") => {
            require_root()?;
            run_dbus_service()
        }
        Some("stage-update") => {
            require_root()?;
            stage_update()
        }
        Some("reboot") => {
            require_root()?;
            reboot_to_staged_update()
        }
        Some("set-auto-policy") => {
            let policy = arguments
                .get(1)
                .map(String::as_str)
                .ok_or_else(|| "set-auto-policy requires a policy".to_string())?;
            if !POLICIES.contains(&policy) {
                return Err(format!(
                    "unknown automatic-update policy {policy:?}; expected one of {}",
                    POLICIES.join(", ")
                ));
            }
            require_root()?;
            set_automatic_policy(policy)
        }
        Some("flatpak-update") => {
            require_root()?;
            update_system_flatpaks()
        }
        Some(command) => Err(format!("unknown command {command:?}")),
        None => {
            print_help();
            Err("no command specified".to_string())
        }
    }
}

fn print_help() {
    println!(
        "castor-helper {}\n\n\
         Usage:\n  \
         castor-helper stage-update\n  \
         castor-helper reboot\n  \
         castor-helper set-auto-policy <none|check|stage|apply>\n\n\
         castor-helper flatpak-update\n\n\
         castor-helper also runs as the root D-Bus service\n  \
         org.siriusos.Castor.Helper when started with --dbus.\n\n\
         This helper must be run as root, normally through pkexec or\n\
         D-Bus activation.",
        env!("CARGO_PKG_VERSION")
    );
}

fn require_root() -> Result<(), String> {
    if unsafe { libc::geteuid() } == 0 {
        Ok(())
    } else {
        Err("this command must be run as root (use pkexec or D-Bus activation)".to_string())
    }
}

struct HelperService;

#[interface(name = "org.siriusos.Castor.Helper1")]
impl HelperService {
    #[zbus(name = "StageUpdate")]
    fn stage_update(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        require_polkit(&header).map_err(zbus::fdo::Error::AccessDenied)?;
        stage_update().map_err(zbus::fdo::Error::Failed)
    }

    #[zbus(name = "Reboot")]
    fn reboot(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        require_polkit(&header).map_err(zbus::fdo::Error::AccessDenied)?;
        reboot_to_staged_update().map_err(zbus::fdo::Error::Failed)
    }

    #[zbus(name = "SetAutomaticPolicy")]
    fn set_automatic_policy(
        &self,
        policy: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        if !POLICIES.contains(&policy) {
            return Err(zbus::fdo::Error::Failed(format!(
                "unknown automatic-update policy {policy:?}"
            )));
        }
        require_polkit(&header).map_err(zbus::fdo::Error::AccessDenied)?;
        set_automatic_policy(policy).map_err(zbus::fdo::Error::Failed)
    }

    #[zbus(name = "UpdateFlatpaks")]
    fn update_flatpaks(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        require_polkit(&header).map_err(zbus::fdo::Error::AccessDenied)?;
        update_system_flatpaks().map_err(zbus::fdo::Error::Failed)
    }
}

fn run_dbus_service() -> Result<(), String> {
    let _connection = zbus::blocking::connection::Builder::system()
        .map_err(|error| format!("could not connect to the system bus: {error}"))?
        .name(DBUS_NAME)
        .map_err(|error| format!("could not request {DBUS_NAME}: {error}"))?
        .serve_at(DBUS_PATH, HelperService)
        .map_err(|error| format!("could not serve {DBUS_PATH}: {error}"))?
        .build()
        .map_err(|error| format!("could not start the D-Bus service: {error}"))?;

    loop {
        std::thread::park();
    }
}

fn require_polkit(header: &Header<'_>) -> Result<(), String> {
    let sender = header
        .sender()
        .ok_or_else(|| "D-Bus call has no sender".to_string())?;
    let output = Command::new("pkcheck")
        .args([
            "--action-id",
            POLKIT_ACTION,
            "--system-bus-name",
            sender.as_str(),
            "--allow-user-interaction",
        ])
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run pkcheck: {error}"))?;

    if output.status.success() {
        return Ok(());
    }

    let code = output
        .status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "signal".to_string());
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "no error output".to_string()
    };
    Err(format!(
        "administrator authentication was not granted (pkcheck exited with status {code}): {detail}"
    ))
}

fn stage_update() -> Result<(), String> {
    run_command("rpm-ostree", &["upgrade"])?;

    if !has_staged_deployment()? {
        return Err(
            "rpm-ostree completed but no staged deployment was found; refresh the update state"
                .to_string(),
        );
    }

    Ok(())
}

fn reboot_to_staged_update() -> Result<(), String> {
    if !has_staged_deployment()? {
        return Err("no staged update is waiting to be applied".to_string());
    }

    run_command("systemctl", &["reboot"])
}

fn set_automatic_policy(policy: &str) -> Result<(), String> {
    let path = Path::new(CONFIG_PATH);
    let current = fs::read_to_string(path).unwrap_or_default();
    let updated = set_automatic_policy_in_config(&current, policy);
    write_config(path, &updated)?;

    run_command("rpm-ostree", &["reload"])?;

    let action = if policy == "none" {
        "disable"
    } else {
        "enable"
    };
    run_command("systemctl", &[action, "--now", TIMER_UNIT])
}

fn update_system_flatpaks() -> Result<(), String> {
    run_command(
        "flatpak",
        &["update", "--system", "--noninteractive", "--assumeyes"],
    )
}

fn run_command(program: &str, arguments: &[&str]) -> Result<(), String> {
    let output = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run {program}: {error}"))?;

    if output.status.success() {
        return Ok(());
    }

    let code = output
        .status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "signal".to_string());
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "no error output".to_string()
    };
    Err(format!(
        "{program} {} failed with status {code}: {detail}",
        arguments.join(" ")
    ))
}

fn command_output(program: &str, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run {program}: {error}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("{program} failed: {stderr}"));
    }

    String::from_utf8(output.stdout)
        .map_err(|error| format!("{program} output was not UTF-8: {error}"))
}

fn has_staged_deployment() -> Result<bool, String> {
    let json = command_output("rpm-ostree", &["status", "--json"])?;
    parse_staged_deployment(&json)
}

pub fn parse_staged_deployment(json: &str) -> Result<bool, String> {
    let value: Value =
        serde_json::from_str(json).map_err(|error| format!("invalid rpm-ostree JSON: {error}"))?;
    let deployments = value
        .get("deployments")
        .and_then(Value::as_array)
        .ok_or_else(|| "rpm-ostree status did not contain deployments".to_string())?;

    Ok(deployments.iter().any(|deployment| {
        deployment
            .get("staged")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }))
}

fn write_config(path: &Path, contents: &str) -> Result<(), String> {
    let file_name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| "invalid configuration path".to_string())?;
    let temporary = path.with_file_name(format!(".{file_name}.castor-{}.tmp", std::process::id()));
    let mode = fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o777)
        .unwrap_or(0o644);

    fs::write(&temporary, contents)
        .map_err(|error| format!("could not write temporary configuration: {error}"))?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("could not set configuration permissions: {error}"))?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!("could not replace configuration: {error}")
    })
}

pub fn set_automatic_policy_in_config(contents: &str, policy: &str) -> String {
    let mut lines: Vec<String> = contents.lines().map(str::to_string).collect();
    let mut section = String::new();
    let mut daemon_header_index = None;
    let mut found_active_policy = false;

    for (index, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim().to_string();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
            if section == "[Daemon]" {
                daemon_header_index = Some(index);
            }
            continue;
        }
        if section == "[Daemon]" && trimmed.starts_with("AutomaticUpdatePolicy=") {
            *line = format!("AutomaticUpdatePolicy={policy}");
            found_active_policy = true;
        }
    }

    if !found_active_policy {
        if let Some(index) = daemon_header_index {
            lines.insert(index + 1, format!("AutomaticUpdatePolicy={policy}"));
        } else {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[Daemon]".to_string());
            lines.push(format!("AutomaticUpdatePolicy={policy}"));
        }
    }

    let mut result = lines.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_policy_after_daemon_header() {
        let input = "[Daemon]\n#AutomaticUpdatePolicy=none\nIdleExitTimeout=60\n";
        let output = set_automatic_policy_in_config(input, "stage");
        assert!(output.contains("[Daemon]\nAutomaticUpdatePolicy=stage\n"));
        assert!(output.contains("#AutomaticUpdatePolicy=none"));
        assert!(output.contains("IdleExitTimeout=60"));
    }

    #[test]
    fn replaces_existing_active_policy_and_duplicates() {
        let input = "[Daemon]\nAutomaticUpdatePolicy=none\nAutomaticUpdatePolicy=check\n[Other]\nAutomaticUpdatePolicy=apply\n";
        let output = set_automatic_policy_in_config(input, "stage");
        assert_eq!(output.matches("AutomaticUpdatePolicy=stage").count(), 2);
        assert!(output.contains("[Other]\nAutomaticUpdatePolicy=apply"));
    }

    #[test]
    fn appends_daemon_section_when_missing() {
        let output = set_automatic_policy_in_config("IdleExitTimeout=60\n", "none");
        assert!(output.ends_with("[Daemon]\nAutomaticUpdatePolicy=none\n"));
    }

    #[test]
    fn detects_staged_deployments() {
        let json = r#"{"deployments":[{"staged":false},{"staged":true}]}"#;
        assert!(parse_staged_deployment(json).unwrap());
        assert!(!parse_staged_deployment(r#"{"deployments":[{"staged":false}]}"#).unwrap());
        assert!(parse_staged_deployment("not json").is_err());
    }
}
