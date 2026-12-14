// In release builds on Windows this is a real GUI app: no console window opens.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> eframe::Result<()> {
    git_mirror::desktop_main()
}
