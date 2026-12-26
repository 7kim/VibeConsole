//! v9 ticket 179: the one PATH lookup. It takes PATH as a value and runs nothing.

use std::ffi::OsStr;
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
use std::path::{Path, PathBuf};
use vibeconsole_core::mappings::{executable_path, programs_on_path};

fn program(dir: &Path, name: &str, mode: u32) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join(name);
    std::fs::write(&file, "").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    file
}

#[test]
fn a_program_is_a_file_that_can_run_in_an_absolute_path_folder() {
    let root = std::env::temp_dir().join(format!("vibeconsole-lookup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (plain, odd, bin) = (
        root.join("plain"),
        root.join(OsStr::from_bytes(b"odd-\xff")),
        root.join("bin"),
    );
    program(&plain, "tool", 0o644);
    std::fs::create_dir_all(plain.join("folder")).unwrap();
    let hidden = program(&odd, "odd-tool", 0o755);
    let tool = program(&bin, "tool", 0o755);
    let again = program(&odd, "tool", 0o755);

    let path = std::env::join_paths([&plain, &odd, &bin]).unwrap();
    assert!(path.to_str().is_none(), "PATH isn't UTF-8");
    // The one that can't run is passed over; the folder that isn't UTF-8 hides no other.
    assert_eq!(
        programs_on_path(&path, "tool").collect::<Vec<_>>(),
        [again, tool.clone()]
    );
    assert_eq!(executable_path(&path, "odd-tool"), Some(hidden));
    assert_eq!(executable_path(&plain, "tool"), None, "can't be run");
    assert_eq!(executable_path(&plain, "folder"), None, "a folder");
    assert_eq!(executable_path("", "tool"), None, "an empty PATH");

    // Reached from here, but not by an absolute folder: another folder would not find it.
    let up = std::env::current_dir().unwrap().components().count() - 1;
    let relative = PathBuf::from("../".repeat(up)).join(bin.strip_prefix("/").unwrap());
    assert!(relative.join("tool").is_file());
    assert_eq!(executable_path(&relative, "tool"), None, "not absolute");
    let both = std::env::join_paths([&relative, &bin]).unwrap();
    assert_eq!(executable_path(&both, "tool"), Some(tool));
    std::fs::remove_dir_all(root).unwrap();
}
