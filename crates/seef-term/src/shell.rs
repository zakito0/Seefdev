use seef_api::platform;

pub fn default_shell() -> String {
    #[cfg(windows)]
    {
        for candidate in ["pwsh.exe", "powershell.exe", "cmd.exe"] {
            if let Some(found) = platform::find_executable(candidate) {
                return found.to_string_lossy().into_owned();
            }
        }
        "cmd.exe".to_string()
    }
    #[cfg(not(windows))]
    {
        if let Ok(shell) = std::env::var("SHELL")
            && !shell.trim().is_empty()
        {
            return shell;
        }
        platform::find_executable("sh")
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/bin/sh".to_string())
    }
}
