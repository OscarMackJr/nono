//! Test-only link fixture helpers (Phase 123, D-01).
//!
//! Unlike the best-effort `try_create_*` helpers elsewhere, creation failure
//! here PANICS: a fixture that silently skips would let a containment test
//! pass without ever exercising a link, which is exactly the vacuous-green
//! hazard this phase exists to prevent. Every helper asserts the result is a
//! real link.

use std::path::Path;

/// Assert that `path` is a real symlink or (Windows) reparse point.
pub(crate) fn assert_is_link(path: &Path) {
    let meta = std::fs::symlink_metadata(path)
        .unwrap_or_else(|e| panic!("fixture link {} is missing: {e}", path.display()));
    #[cfg(windows)]
    let is_link = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let is_link = meta.file_type().is_symlink();
    assert!(
        is_link,
        "fixture {} was created but is not a real link",
        path.display()
    );
}

/// Create a directory link `link` -> `target` (junction on Windows, symlink
/// elsewhere). Panics on failure.
pub(crate) fn make_dir_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .unwrap_or_else(|| panic!("SystemRoot is not set; cannot locate cmd.exe"));
        let cmd = Path::new(&root).join("System32").join("cmd.exe");
        let out = std::process::Command::new(cmd)
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap_or_else(|e| panic!("failed to spawn mklink /J: {e}"));
        assert!(
            out.status.success(),
            "mklink /J {} {} failed: {}{}",
            link.display(),
            target.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).unwrap_or_else(|e| {
            panic!(
                "symlink {} -> {} failed: {e}",
                link.display(),
                target.display()
            )
        });
    }
    assert_is_link(link);
}

/// Create a file link `link` -> `target`. Panics on failure.
pub(crate) fn make_file_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link).unwrap_or_else(|e| {
            panic!(
                "symlink_file {} -> {} failed (needs Developer Mode or elevation): {e}",
                link.display(),
                target.display()
            )
        });
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).unwrap_or_else(|e| {
            panic!(
                "symlink {} -> {} failed: {e}",
                link.display(),
                target.display()
            )
        });
    }
    assert_is_link(link);
}

/// Run `f` with the user config dir pointed at a fresh tempdir, holding the
/// process-wide env lock and restoring the environment on return. `f` receives
/// the canonical tempdir root (the config dir).
pub(crate) fn with_pack_env<F, R>(f: F) -> R
where
    F: FnOnce(&Path) -> R,
{
    let _lock = crate::test_env::lock_env();
    let tmp = tempfile::TempDir::new().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let root = tmp
        .path()
        .canonicalize()
        .unwrap_or_else(|e| panic!("canonicalize tempdir: {e}"));
    let root_str = root
        .to_str()
        .unwrap_or_else(|| panic!("tempdir path is not UTF-8"));
    let _env = crate::test_env::EnvVarGuard::set_all(&[
        ("XDG_CONFIG_HOME", root_str),
        ("APPDATA", root_str),
    ]);
    f(&root)
}

#[derive(Clone, Default)]
struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut guard) = self.0.lock() {
            guard.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Run `f` with a thread-local tracing subscriber at DEBUG level and return
/// everything it logged (so tests can assert a warn/debug trace was emitted).
pub(crate) fn capture_logs<F: FnOnce()>(f: F) -> String {
    let buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(buf.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, f);
    let bytes = buf.0.lock().map(|g| g.clone()).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Write a fixture pack at `<store>/<ns>/<pack>` (the path is built by hand so
/// names the strict grammar now rejects, e.g. `.hidden`, can still be
/// installed on disk). With `install_as` it declares one profile artifact and
/// writes `profiles/<install_as>.json`; with `corrupt_manifest` it writes an
/// unparseable `package.json`. Must be called inside [`with_pack_env`].
pub(crate) fn write_test_pack(
    ns: &str,
    pack: &str,
    install_as: Option<&str>,
    corrupt_manifest: bool,
) -> std::path::PathBuf {
    let store = crate::package::package_store_dir().unwrap_or_else(|e| panic!("store dir: {e}"));
    let dir = store.join(ns).join(pack);
    std::fs::create_dir_all(dir.join("profiles")).unwrap_or_else(|e| panic!("mkdir pack: {e}"));
    if corrupt_manifest {
        std::fs::write(dir.join("package.json"), "{ this is not json")
            .unwrap_or_else(|e| panic!("write manifest: {e}"));
    } else if let Some(name) = install_as {
        let manifest = serde_json::json!({
            "schema_version": 1,
            "name": pack,
            "artifacts": [{
                "type": "profile",
                "path": format!("profiles/{name}.json"),
                "install_as": name,
            }],
        });
        std::fs::write(dir.join("package.json"), manifest.to_string())
            .unwrap_or_else(|e| panic!("write manifest: {e}"));
        std::fs::write(
            dir.join("profiles").join(format!("{name}.json")),
            format!(r#"{{"meta":{{"name":"{name}"}}}}"#),
        )
        .unwrap_or_else(|e| panic!("write profile: {e}"));
    }
    dir
}
