//! Meridian as an AppImage on Linux. The AppImage brings its own GTK and WebKit, and tells them where their files are
//! through environment variables. The programs that Meridian starts (Python, Proton, the game, xdg-open) belong to the
//! system and must not get them.

use std::process::Command;

/// The variables a program of the system has to get instead of ours: a new value, or None to take it away.
fn host_environment(vars: &[(String, String)], mount: &str) -> Vec<(String, Option<String>)> {
    if mount.is_empty() { return Vec::new(); }
    let ours = |part: &str| part == mount || part.strip_prefix(mount).is_some_and(|rest| rest.starts_with('/'));
    let mut out = Vec::new();
    for (name, value) in vars {
        if ["APPIMAGE", "ARGV0", "OWD"].contains(&name.as_str()) {
            out.push((name.clone(), None));
        } else if value.split(':').any(ours) {
            let kept = value.split(':').filter(|part| !part.is_empty() && !ours(part)).collect::<Vec<_>>().join(":");
            out.push((name.clone(), (!kept.is_empty()).then_some(kept)));
        }
    }
    out
}

fn changes() -> Vec<(String, Option<String>)> {
    let Ok(mount) = std::env::var("APPDIR") else { return Vec::new() };
    let vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).collect();
    host_environment(&vars, mount.trim_end_matches('/'))
}

/// Gives a program of the system its own environment. Changes nothing outside an AppImage.
pub(crate) fn as_host(command: &mut Command) -> &mut Command {
    for (name, value) in changes() {
        match value { Some(value) => command.env(name, value), None => command.env_remove(name) };
    }
    command
}

pub(crate) fn as_host_async(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    as_host(command.as_std_mut());
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_of_the_system_gets_nothing_of_the_appimage() {
        let own = |name: &str, value: &str| (name.to_string(), value.to_string());
        let vars = [
            own("APPDIR", "/tmp/.mount_MerX1"), own("APPIMAGE", "/home/a/Meridian.AppImage"),
            own("LD_LIBRARY_PATH", "/tmp/.mount_MerX1/usr/lib:/opt/lib"), own("GTK_PATH", "/tmp/.mount_MerX1/usr/lib/gtk-3.0"),
            own("XDG_DATA_DIRS", "/tmp/.mount_MerX1/usr/share:/usr/share::/usr/local/share"),
            own("HOME", "/home/a"), own("OTHER", "/tmp/.mount_MerX1b/lib"),
        ];
        let set = |name: &str, value: Option<&str>| (name.to_string(), value.map(str::to_string));
        assert_eq!(host_environment(&vars, "/tmp/.mount_MerX1"), [
            set("APPDIR", None), set("APPIMAGE", None), set("LD_LIBRARY_PATH", Some("/opt/lib")), set("GTK_PATH", None),
            set("XDG_DATA_DIRS", Some("/usr/share:/usr/local/share")),
        ]);
        assert!(host_environment(&vars, "").is_empty());
    }
}
