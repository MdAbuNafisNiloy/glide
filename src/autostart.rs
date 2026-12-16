//! "Start Glide when I sign in": an autostart entry on Linux, a Run key on Windows.

use anyhow::Result;

pub fn set(on: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(not(windows))]
    {
        let dir = dirs::config_dir().ok_or_else(|| anyhow::anyhow!("no config folder"))?.join("autostart");
        let file = dir.join("glide.desktop");
        if on {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(
                &file,
                format!("[Desktop Entry]\nType=Application\nName=Glide\nComment=Voice computer assistant\nExec=\"{}\"\nIcon=glide\nTerminal=false\nX-GNOME-Autostart-enabled=true\n", exe.display()),
            )?;
        } else if file.exists() {
            std::fs::remove_file(&file)?;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let mut c = std::process::Command::new("reg");
        if on {
            c.args(["add", key, "/v", "Glide", "/t", "REG_SZ", "/d"]).arg(format!("\"{}\"", exe.display())).arg("/f");
        } else {
            c.args(["delete", key, "/v", "Glide", "/f"]);
        }
        c.creation_flags(0x08000000);
        let st = c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status()?;
        if on && !st.success() {
            anyhow::bail!("reg add failed");
        }
    }
    Ok(())
}
