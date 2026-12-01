//! Windows autostart management: the `DevinTab` value under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "DevinTab";

/// True when the autostart value exists and points anywhere (we do not
/// validate the path — a stale entry still counts as "enabled" so the user
/// can toggle it off cleanly).
pub fn is_enabled() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey(RUN_KEY) else {
        return false;
    };
    key.get_value::<String, _>(VALUE_NAME).is_ok()
}

/// Register the current executable to start with Windows. The path is
/// quoted so spaces in the install location survive the Run-key parsing.
pub fn enable() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let value = format!("\"{}\"", exe.display());
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(RUN_KEY)?;
    key.set_value(VALUE_NAME, &value)
}

/// Remove the autostart value. A missing value is not an error.
pub fn disable() -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(RUN_KEY)?;
    match key.delete_value(VALUE_NAME) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}
