//! 6 Apps & profiles: deleting a profile, and exporting one to a file.

use super::*;

/// Delete profile `name`, and the lock if it is on it: a lock on a missing profile refuses
/// the save.
pub(super) fn delete_profile(path: &Path, name: &str) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    config.profiles.retain(|p| p.name != name);
    if matches!(&config.lock, Some(mappings::Lock::Profile(locked)) if locked == name) {
        config.lock = None;
    }
    mappings::save_config(path, &config)
}

/// Export profile `name` to `profiles/`. Two names can make one file name ("C++" and "C#";
/// `profile.profile` when no ASCII letter or digit is left), so replacing is asked first,
/// as for presets.
pub(super) fn export_profile(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let config = mappings::load_config(path)?;
    let text = vibeconsole_core::exchange::export_profile(
        config
            .profile(name)
            .ok_or("validation: this profile no longer exists")?,
    )?;
    let dir = beside(path, "profiles");
    std::fs::create_dir_all(&dir).map_err(stage(Stage::FileIo))?;
    let file_name = mappings::profile_file_name(name);
    let file = dir.join(&file_name);
    if file.exists()
        && question(
            ui,
            &format!("{file_name} exists, maybe from another profile. Replace the file?"),
            &strings(&["Cancel", "Replace"]),
        )? != Some(1)
    {
        return Ok(());
    }
    crate::actions::write_atomic(&file, &text).map_err(stage(Stage::FileIo))?;
    choose(
        ui,
        &format!("Exported to {}", file.display()),
        &strings(&["Back"]),
    )?;
    Ok(())
}
