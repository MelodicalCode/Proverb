#[cfg(target_os = "linux")]
pub fn integrate_appimage() -> std::io::Result<()> {
    let Some(appimage) = std::env::var_os("APPIMAGE") else {
        return Ok(());
    };
    let Some(data_dir) = dirs::data_dir() else {
        return Ok(());
    };
    let applications = data_dir.join("applications");
    let icons = data_dir.join("icons/hicolor/128x128/apps");
    std::fs::create_dir_all(&applications)?;
    std::fs::create_dir_all(&icons)?;
    let icon = icons.join("proverb.png");
    std::fs::write(&icon, include_bytes!("../icons/128x128.png"))?;
    let executable = quote_exec(&appimage.to_string_lossy());
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Proverb\nComment=Local AI desktop application\nExec={executable}\nIcon={}\nTerminal=false\nStartupWMClass=proverb\nCategories=Development;\n",
        icon.display()
    );
    std::fs::write(applications.join("proverb.desktop"), entry)
}

#[cfg(target_os = "linux")]
fn quote_exec(path: &str) -> String {
    // Desktop entries unescape string values before parsing the Exec command.
    let quoted = path.replace('\\', "\\\\").replace('`', "\\`").replace('$', "\\$").replace('"', "\\\"");
    format!("\"{}\"", quoted.replace('\\', "\\\\").replace('%', "%%").replace('\n', "\\n").replace('\r', "\\r"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::quote_exec;

    #[test]
    fn quotes_appimage_paths_with_spaces() {
        assert_eq!(quote_exec("/home/user/My Apps/Proverb.AppImage"), "\"/home/user/My Apps/Proverb.AppImage\"");
    }

    #[test]
    fn escapes_desktop_field_codes_and_shell_metacharacters() {
        assert_eq!(quote_exec("/tmp/50%/$app\".AppImage"), "\"/tmp/50%%/\\\\$app\\\\\".AppImage\"");
    }
}
