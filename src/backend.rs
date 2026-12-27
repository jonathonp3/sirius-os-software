use std::collections::HashSet;
use std::fs;
use std::process::Command;

use serde_json::Value;

const GEARLEVER_APP_ID: &str = "it.mijorus.gearlever";

#[derive(Debug, Clone)]
pub struct Deployment {
    pub image_ref: String,
    pub version: String,
    pub checksum: String,
    pub booted: bool,
    pub staged: bool,
    pub requested_local_packages: Vec<String>,
    pub requested_packages: Vec<String>,
    pub base_removals: Vec<String>,
    pub timestamp: Option<i64>,
}

impl Deployment {
    pub fn image_display(&self) -> String {
        display_image_reference(&self.image_ref)
    }

    pub fn title(&self) -> &'static str {
        if self.booted {
            "Booted"
        } else if self.staged {
            "Staged"
        } else {
            "Previous"
        }
    }

    pub fn layered_packages(&self) -> Vec<&str> {
        self.requested_local_packages
            .iter()
            .chain(self.requested_packages.iter())
            .map(String::as_str)
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub summary: String,
    pub layered: bool,
}

#[derive(Debug, Clone)]
pub struct FlatpakApp {
    pub id: String,
    pub name: String,
    pub version: String,
    pub origin: String,
    pub installation: String,
    pub branch: String,
}

#[derive(Debug, Clone)]
pub struct AppImage {
    pub name: String,
    pub path: String,
    pub current_version: Option<String>,
    pub available_version: Option<String>,
    pub manager: Option<String>,
    pub running: bool,
}

#[derive(Debug, Clone)]
pub struct Inventory {
    pub deployments: Vec<Deployment>,
    pub image_error: Option<String>,
    pub packages: Vec<Package>,
    pub packages_error: Option<String>,
    pub flatpaks: Vec<FlatpakApp>,
    pub flatpaks_error: Option<String>,
    pub appimages: Vec<AppImage>,
    pub appimages_error: Option<String>,
    pub gearlever_schema_version: Option<u64>,
    pub auto_update_policy: String,
    pub auto_update_timer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheck {
    pub available: bool,
    pub size: Option<String>,
    pub layers: Option<u32>,
}

pub fn collect_inventory() -> Inventory {
    let (deployments, image_error) = match read_deployments() {
        Ok(deployments) => (deployments, None),
        Err(error) => (Vec::new(), Some(error)),
    };

    let layered: HashSet<String> = deployments
        .iter()
        .flat_map(|deployment| deployment.layered_packages())
        .map(str::to_string)
        .collect();

    let (packages, packages_error) = match read_packages(&layered) {
        Ok(packages) => (packages, None),
        Err(error) => (Vec::new(), Some(error)),
    };

    let (flatpaks, flatpaks_error) = match read_flatpaks() {
        Ok(flatpaks) => (flatpaks, None),
        Err(error) => (Vec::new(), Some(error)),
    };

    let (appimages, gearlever_schema_version, appimages_error) = match read_appimages() {
        Ok((appimages, schema_version)) => (appimages, schema_version, None),
        Err(error) => (Vec::new(), None, Some(error)),
    };

    let (auto_update_policy, auto_update_timer) = read_auto_update_state();

    Inventory {
        deployments,
        image_error,
        packages,
        packages_error,
        flatpaks,
        flatpaks_error,
        appimages,
        appimages_error,
        gearlever_schema_version,
        auto_update_policy,
        auto_update_timer,
    }
}

fn command_output(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run {program}: {error}"))?;

    if !output.status.success() {
        let status = output
            .status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "signal".to_string());
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            "no error output".to_string()
        } else {
            stderr
        };
        return Err(format!("{program} exited with status {status}: {detail}"));
    }

    String::from_utf8(output.stdout)
        .map_err(|error| format!("{program} output was not UTF-8: {error}"))
}

fn read_deployments() -> Result<Vec<Deployment>, String> {
    let json = command_output("rpm-ostree", &["status", "--json"])?;
    parse_deployments_json(&json)
}

pub fn parse_deployments_json(json: &str) -> Result<Vec<Deployment>, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("invalid rpm-ostree status JSON: {error}"))?;
    let deployments = value
        .get("deployments")
        .and_then(Value::as_array)
        .ok_or_else(|| "rpm-ostree status did not contain deployments".to_string())?;

    let parsed = deployments
        .iter()
        .map(|deployment| Deployment {
            image_ref: string_field(deployment, "container-image-reference"),
            version: string_field(deployment, "version"),
            checksum: string_field(deployment, "checksum"),
            booted: bool_field(deployment, "booted"),
            staged: bool_field(deployment, "staged"),
            requested_local_packages: string_array_field(deployment, "requested-local-packages"),
            requested_packages: string_array_field(deployment, "requested-packages"),
            base_removals: string_array_field(deployment, "base-removals"),
            timestamp: deployment.get("timestamp").and_then(Value::as_i64),
        })
        .collect();

    Ok(parsed)
}

fn string_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn string_array_field(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn display_image_reference(reference: &str) -> String {
    reference
        .strip_prefix("ostree-image-signed:docker://")
        .or_else(|| reference.strip_prefix("ostree-unverified-image:docker://"))
        .or_else(|| reference.strip_prefix("ostree-unverified-registry:"))
        .or_else(|| reference.strip_prefix("ostree-image-signed:"))
        .unwrap_or(reference)
        .to_string()
}

fn read_packages(layered: &HashSet<String>) -> Result<Vec<Package>, String> {
    let output = command_output(
        "rpm",
        &[
            "-qa",
            "--qf",
            "%{NAME}\t%{VERSION}-%{RELEASE}\t%{ARCH}\t%{SUMMARY}\n",
        ],
    )?;
    Ok(parse_rpm_packages(&output, layered))
}

pub fn parse_rpm_packages(output: &str, layered: &HashSet<String>) -> Vec<Package> {
    let mut packages = Vec::new();

    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut fields = line.splitn(4, '\t');
        let name = fields.next().unwrap_or_default().to_string();
        if name.is_empty() {
            continue;
        }
        let version = fields.next().unwrap_or_default().to_string();
        let arch = fields.next().unwrap_or_default().to_string();
        let summary = fields.next().unwrap_or_default().trim().to_string();
        let is_layered = layered.contains(&name);
        packages.push(Package {
            name,
            version,
            arch,
            summary,
            layered: is_layered,
        });
    }

    packages.sort_by_key(|package| package.name.to_lowercase());
    packages
}

fn read_flatpaks() -> Result<Vec<FlatpakApp>, String> {
    let output = command_output(
        "flatpak",
        &[
            "list",
            "--app",
            "--columns=application,name,version,origin,installation,branch",
        ],
    )?;
    Ok(parse_flatpak_list(&output))
}

pub fn parse_flatpak_list(output: &str) -> Vec<FlatpakApp> {
    let mut apps = Vec::new();

    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let id = fields.next().unwrap_or_default().to_string();
        if id.is_empty() {
            continue;
        }
        let name = fields.next().unwrap_or_default().to_string();
        let version = fields.next().unwrap_or_default().to_string();
        let origin = fields.next().unwrap_or_default().to_string();
        let installation = fields.next().unwrap_or_default().to_string();
        let branch = fields.next().unwrap_or_default().to_string();

        apps.push(FlatpakApp {
            id,
            name,
            version,
            origin,
            installation,
            branch,
        });
    }

    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

fn read_appimages() -> Result<(Vec<AppImage>, Option<u64>), String> {
    let output = command_output(
        "flatpak",
        &[
            "run",
            "--command=gearlever",
            GEARLEVER_APP_ID,
            "--list-installed",
            "--json",
        ],
    )?;
    parse_gearlever_json(&output)
}

pub fn parse_gearlever_json(output: &str) -> Result<(Vec<AppImage>, Option<u64>), String> {
    let value: Value = serde_json::from_str(output)
        .map_err(|error| format!("invalid Gear Lever JSON: {error}"))?;
    let schema_version = value.get("schema_version").and_then(Value::as_u64);
    let installed = value
        .get("installed")
        .and_then(Value::as_array)
        .ok_or_else(|| "Gear Lever JSON did not contain installed AppImages".to_string())?;

    let appimages = installed
        .iter()
        .map(|app| AppImage {
            name: string_field(app, "name"),
            path: string_field(app, "path"),
            current_version: optional_string_field(app, "current_version"),
            available_version: optional_string_field(app, "available_version"),
            manager: optional_string_field(app, "manager"),
            running: bool_field(app, "running"),
        })
        .collect();

    Ok((appimages, schema_version))
}

fn optional_string_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

pub fn check_update() -> Result<UpdateCheck, String> {
    let output = Command::new("rpm-ostree")
        .args(["upgrade", "--check", "--unchanged-exit-77"])
        .env("LC_ALL", "C")
        .output()
        .map_err(|error| format!("could not run rpm-ostree upgrade --check: {error}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    parse_update_check_output(output.status.code(), &stdout, &stderr)
}

pub fn parse_update_check_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<UpdateCheck, String> {
    match exit_code {
        Some(0) => {
            let size = output_field(stdout, "Size");
            let layers = output_field(stdout, "Total layers").and_then(|value| value.parse().ok());
            Ok(UpdateCheck {
                available: true,
                size,
                layers,
            })
        }
        Some(77) => Ok(UpdateCheck {
            available: false,
            size: None,
            layers: None,
        }),
        Some(code) => {
            let detail = if stderr.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            };
            Err(format!(
                "rpm-ostree upgrade --check exited with status {code}: {detail}"
            ))
        }
        None => Err("rpm-ostree upgrade --check was terminated by a signal".to_string()),
    }
}

fn output_field(output: &str, label: &str) -> Option<String> {
    for line in output.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(label) {
            let rest = rest.trim_start_matches(':').trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

fn read_auto_update_state() -> (String, String) {
    let policy = fs::read_to_string("/etc/rpm-ostreed.conf")
        .ok()
        .and_then(|contents| parse_automatic_policy(&contents))
        .unwrap_or_else(|| "none".to_string());
    let timer = read_timer_state().unwrap_or_else(|| "unknown".to_string());
    (policy, timer)
}

pub fn parse_automatic_policy(contents: &str) -> Option<String> {
    let mut in_daemon = false;

    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_daemon = line == "[Daemon]";
            continue;
        }
        if !in_daemon {
            continue;
        }
        if let Some(value) = line.strip_prefix("AutomaticUpdatePolicy=") {
            return Some(value.trim().to_string());
        }
    }

    None
}

fn read_timer_state() -> Option<String> {
    let output = Command::new("systemctl")
        .args(["is-enabled", "rpm-ostreed-automatic.timer"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !stdout.is_empty() {
        return Some(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        None
    } else {
        Some(stderr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deployments_and_layered_packages() {
        let json = r#"{
            "deployments": [
                {
                    "container-image-reference": "ostree-image-signed:docker://ghcr.io/example/os:latest",
                    "version": "45.1",
                    "checksum": "abc123",
                    "booted": true,
                    "staged": false,
                    "requested-local-packages": ["htop", "ripgrep"],
                    "requested-packages": null,
                    "base-removals": ["firefox"],
                    "timestamp": 1700000000
                },
                {
                    "container-image-reference": "ostree-image-signed:docker://ghcr.io/example/os:latest",
                    "version": "45.0",
                    "checksum": "def456",
                    "booted": false,
                    "staged": true,
                    "requested-local-packages": [],
                    "requested-packages": [],
                    "base-removals": []
                }
            ]
        }"#;

        let deployments = parse_deployments_json(json).unwrap();
        assert_eq!(deployments.len(), 2);
        assert_eq!(deployments[0].version, "45.1");
        assert!(deployments[0].booted);
        assert_eq!(deployments[0].title(), "Booted");
        assert_eq!(deployments[0].image_display(), "ghcr.io/example/os:latest");
        assert_eq!(deployments[0].layered_packages(), vec!["htop", "ripgrep"]);
        assert_eq!(deployments[0].base_removals, vec!["firefox"]);
        assert_eq!(deployments[1].title(), "Staged");
    }

    #[test]
    fn parses_rpm_inventory_and_marks_layers() {
        let output = "htop\t3.4.1-1.fc45\tx86_64\tInteractive process viewer\n\
                      bash\t5.2.37-1.fc45\tx86_64\tThe GNU Bourne Again shell\n";
        let layered = HashSet::from(["htop".to_string()]);
        let packages = parse_rpm_packages(output, &layered);

        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].name, "bash");
        assert!(!packages[0].layered);
        assert_eq!(packages[1].name, "htop");
        assert!(packages[1].layered);
        assert_eq!(packages[1].summary, "Interactive process viewer");
    }

    #[test]
    fn parses_flatpak_columns() {
        let output = "com.discordapp.Discord\tDiscord\t1.0.177\tflathub\tsystem\tstable\n\
                      it.mijorus.gearlever\tGear Lever\t4.6.2\tflathub\tsystem\tstable\n";
        let apps = parse_flatpak_list(output);

        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].id, "com.discordapp.Discord");
        assert_eq!(apps[0].origin, "flathub");
        assert_eq!(apps[1].name, "Gear Lever");
    }

    #[test]
    fn parses_gearlever_json() {
        let output = r#"{
            "schema_version": 1,
            "installed": [
                {
                    "name": "Mira",
                    "path": "/home/user/.local/appimages/mira.appimage",
                    "current_version": "0.1.1",
                    "available_version": null,
                    "manager": "GithubUpdater",
                    "running": false
                }
            ]
        }"#;
        let (apps, schema) = parse_gearlever_json(output).unwrap();

        assert_eq!(schema, Some(1));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Mira");
        assert_eq!(apps[0].current_version.as_deref(), Some("0.1.1"));
        assert_eq!(apps[0].manager.as_deref(), Some("GithubUpdater"));
        assert!(!apps[0].running);
    }

    #[test]
    fn parses_update_check_results() {
        let available = parse_update_check_output(
            Some(0),
            "AvailableUpdate:\n   Total layers: 79\n           Size: 4.5 GB\n",
            "Note: --check may be unreliable.",
        )
        .unwrap();
        assert!(available.available);
        assert_eq!(available.size.as_deref(), Some("4.5 GB"));
        assert_eq!(available.layers, Some(79));

        let up_to_date = parse_update_check_output(Some(77), "", "").unwrap();
        assert!(!up_to_date.available);

        assert!(parse_update_check_output(Some(1), "", "network failed").is_err());
    }

    #[test]
    fn parses_automatic_update_policy() {
        let contents = "[Daemon]\n#AutomaticUpdatePolicy=none\nAutomaticUpdatePolicy=stage\nIdleExitTimeout=60\n";
        assert_eq!(parse_automatic_policy(contents).as_deref(), Some("stage"));
        assert_eq!(
            parse_automatic_policy("[Other]\nAutomaticUpdatePolicy=apply\n"),
            None
        );
        assert_eq!(
            display_image_reference("ostree-image-signed:docker://ghcr.io/a/b:latest"),
            "ghcr.io/a/b:latest"
        );
    }
}
