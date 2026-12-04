use milim_core::paths::Paths;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, Layer};

const LOG_LIMIT_BYTES: u64 = 5 * 1024 * 1024;
const MESSAGE_LIMIT_BYTES: usize = 2 * 1024;
const DETAIL_LIMIT_BYTES: usize = 8 * 1024;
const TRUNCATED: &str = "...[truncated]";

pub fn log_dir() -> PathBuf {
    Paths::resolve().root().join("logs")
}

/// Which events reach `desktop.log`.
///
/// The desktop's own code logs under `app_lib` (the Tauri library crate) and
/// the explicit `milim_desktop` targets, and is kept from INFO up. The milim
/// library crates it embeds (`milim_server`, `milim_storage`, ...) are kept
/// from WARN up, so a failure inside them is on record without their routine
/// chatter. Everything else (the webview, HTTP, and async runtimes) is left
/// out.
fn records(target: &str, level: tracing::Level) -> bool {
    let within = |root: &str| {
        target
            .strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    };
    if within("app_lib") || within("milim_desktop") {
        level <= tracing::Level::INFO
    } else if target.starts_with("milim_") {
        level <= tracing::Level::WARN
    } else {
        false
    }
}

fn file_layer<S>(writer: RotatingWriter) -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .with_filter(tracing_subscriber::filter::filter_fn(|metadata| {
            records(metadata.target(), *metadata.level())
        }))
}

/// The text a panic was raised with, for the log.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("panic payload is not text");
    capped(message, MESSAGE_LIMIT_BYTES)
}

pub fn init() -> std::result::Result<PathBuf, String> {
    // Diagnostics is the first code to touch the data root, so this is where
    // a new root is created owner-only and an older, looser one is closed.
    let root_permissions = Paths::resolve().ensure_private_root();
    let dir = log_dir();
    let writer = RotatingWriter::new(&dir, LOG_LIMIT_BYTES).map_err(|e| e.to_string())?;
    tracing_subscriber::registry()
        .with(file_layer(writer))
        .try_init()
        .map_err(|e| e.to_string())?;

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = panic_message(info.payload());
        if let Some(location) = info.location() {
            tracing::error!(
                target: "milim_desktop::panic",
                message = %message,
                file = location.file(),
                line = location.line(),
                column = location.column(),
                "desktop panic"
            );
        } else {
            tracing::error!(target: "milim_desktop::panic", message = %message, "desktop panic");
        }
        previous(info);
    }));
    tracing::info!(target: "milim_desktop", "desktop diagnostics initialized");
    if let Err(error) = root_permissions {
        tracing::warn!(
            target: "milim_desktop",
            "could not restrict the data folder to its owner: {error}"
        );
    }
    Ok(dir)
}

pub fn record_frontend_error(message: &str, detail: Option<&str>) {
    let message = capped(message, MESSAGE_LIMIT_BYTES);
    let detail = detail.map(|value| capped(value, DETAIL_LIMIT_BYTES));
    tracing::error!(
        target: "milim_desktop::renderer",
        message = %message,
        detail = detail.as_deref().unwrap_or(""),
        "frontend error"
    );
}

const STARTUP_ERROR_TITLE: &str = "milim could not start";

/// Record a fatal startup error, show it in a native alert, and exit.
///
/// Startup runs before Tauri owns a window, so the dialog plugin is not
/// available yet. The alert uses tools that ship with the OS, and the message
/// is passed as an argument or environment value rather than spliced into a
/// script.
pub fn fatal_startup_error(message: &str) -> ! {
    let message = capped(message, MESSAGE_LIMIT_BYTES);
    tracing::error!(target: "milim_desktop::startup", error = %message, "desktop startup failed");
    eprintln!("{STARTUP_ERROR_TITLE}: {message}");
    let body = format!(
        "{message}\n\nDetails are in the diagnostics log at {}.",
        log_dir().display()
    );
    show_native_alert(&body);
    std::process::exit(1);
}

fn show_native_alert(body: &str) {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("osascript");
        command.args([
            "-e",
            "on run argv",
            "-e",
            &format!(
                "display alert \"{STARTUP_ERROR_TITLE}\" message (item 1 of argv) as critical"
            ),
            "-e",
            "end run",
            body,
        ]);
        command
    } else if cfg!(windows) {
        let mut command = std::process::Command::new("powershell.exe");
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Add-Type -AssemblyName PresentationFramework; [void][System.Windows.MessageBox]::Show($env:MILIM_STARTUP_ERROR, '{STARTUP_ERROR_TITLE}', 'OK', 'Error')"
                ),
            ])
            .env("MILIM_STARTUP_ERROR", body);
        milim_core::proc::hide_console(&mut command);
        command
    } else {
        let mut command = std::process::Command::new("zenity");
        command.args(["--error", "--title", STARTUP_ERROR_TITLE, "--text", body]);
        command
    };
    if let Err(error) = command.status() {
        eprintln!("could not show the startup error dialog: {error}");
    }
}

fn capped(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.to_string();
    }
    if limit <= TRUNCATED.len() {
        let mut end = limit.min(value.len());
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        return value[..end].to_string();
    }
    let budget = limit.saturating_sub(TRUNCATED.len());
    let mut end = budget.min(value.len());
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &value[..end], TRUNCATED)
}

#[derive(Clone)]
struct RotatingWriter {
    state: Arc<Mutex<RotatingState>>,
}

struct RotatingState {
    current: PathBuf,
    previous: PathBuf,
    file: Option<File>,
    bytes: u64,
    limit: u64,
}

impl RotatingWriter {
    fn new(dir: &Path, limit: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let current = dir.join("desktop.log");
        let previous = dir.join("desktop.previous.log");
        let bytes = fs::metadata(&current).map(|value| value.len()).unwrap_or(0);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&current)?;
        Ok(Self {
            state: Arc::new(Mutex::new(RotatingState {
                current,
                previous,
                file: Some(file),
                bytes,
                limit,
            })),
        })
    }
}

impl RotatingState {
    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        let rotation = (|| {
            match fs::remove_file(&self.previous) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            if self.current.exists() {
                fs::rename(&self.current, &self.previous)?;
            }
            Ok(())
        })();
        self.file = Some(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.current)?,
        );
        self.bytes = fs::metadata(&self.current)
            .map(|value| value.len())
            .unwrap_or(0);
        rotation
    }
}

impl Write for RotatingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        // Error text from a provider or an MCP server can quote the request
        // it rejected, so every line is masked with the privacy gate's
        // credential detectors before it reaches the file. tracing hands over
        // one whole event per write.
        let scrubbed = std::str::from_utf8(buffer)
            .ok()
            .map(milim_server::privacy::scrub_credentials);
        let bytes = scrubbed.as_deref().map_or(buffer, str::as_bytes);
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("diagnostics log lock poisoned"))?;
        if state.bytes > 0 && state.bytes.saturating_add(bytes.len() as u64) > state.limit {
            state.rotate()?;
        }
        // ponytail: a single oversized tracing write is truncated; add structured chunking only if real logs need it.
        let allowed = bytes.len().min(state.limit as usize);
        state
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("diagnostics log unavailable"))?
            .write_all(&bytes[..allowed])?;
        state.bytes = state.bytes.saturating_add(allowed as u64);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("diagnostics log lock poisoned"))?;
        state
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("diagnostics log unavailable"))?
            .flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "milim-diagnostics-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ))
    }

    #[test]
    fn diagnostics_filter_keeps_desktop_info_and_library_warnings() {
        use tracing::Level;
        // The Tauri library crate is `app_lib`; it used to be dropped whole.
        for target in [
            "app_lib",
            "app_lib::secret_storage",
            "milim_desktop",
            "milim_desktop::panic",
        ] {
            assert!(records(target, Level::ERROR), "{target}");
            assert!(records(target, Level::WARN), "{target}");
            assert!(records(target, Level::INFO), "{target}");
            assert!(!records(target, Level::DEBUG), "{target}");
            assert!(!records(target, Level::TRACE), "{target}");
        }
        for target in ["milim_server", "milim_server::lib", "milim_mcp_client"] {
            assert!(records(target, Level::ERROR), "{target}");
            assert!(records(target, Level::WARN), "{target}");
            assert!(!records(target, Level::INFO), "{target}");
            assert!(!records(target, Level::DEBUG), "{target}");
        }
        for target in ["hyper", "tauri::manager", "app_library", "milim", "reqwest"] {
            assert!(!records(target, Level::ERROR), "{target}");
        }
    }

    #[test]
    fn diagnostics_log_receives_filtered_events_with_credentials_masked() {
        let dir = temp_dir("events");
        let writer = RotatingWriter::new(&dir, LOG_LIMIT_BYTES).expect("writer");
        let token = format!("sk-{}", "a1B2".repeat(8));
        let subscriber = tracing_subscriber::registry().with(file_layer(writer));
        tracing::subscriber::with_default(subscriber, || {
            // No explicit target: the module path, `app_lib::diagnostics::tests`.
            tracing::warn!("provider registry unavailable: disk full");
            tracing::info!("desktop-info-event");
            tracing::debug!("desktop-debug-event");
            tracing::warn!(target: "milim_server::lib", "library-warn-event");
            tracing::info!(target: "milim_server::lib", "library-info-event");
            tracing::error!(target: "hyper", "third-party-event");
            tracing::warn!(target: "milim_mcp_client", "connect failed: Authorization: Bearer {token}");
        });

        let log = fs::read_to_string(dir.join("desktop.log")).expect("log");
        assert!(
            log.contains("provider registry unavailable: disk full"),
            "{log}"
        );
        assert!(log.contains("desktop-info-event"), "{log}");
        assert!(log.contains("library-warn-event"), "{log}");
        assert!(log.contains("connect failed"), "{log}");
        for absent in [
            "desktop-debug-event",
            "library-info-event",
            "third-party-event",
            token.as_str(),
        ] {
            assert!(!log.contains(absent), "{absent} in {log}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostics_panic_message_is_recovered_and_capped() {
        let payload = std::panic::catch_unwind(|| panic!("index {} out of range", 7)).unwrap_err();
        assert_eq!(panic_message(payload.as_ref()), "index 7 out of range");
        let payload = std::panic::catch_unwind(|| panic!("static message")).unwrap_err();
        assert_eq!(panic_message(payload.as_ref()), "static message");
        let payload = std::panic::catch_unwind(|| std::panic::panic_any(7_u8)).unwrap_err();
        assert_eq!(panic_message(payload.as_ref()), "panic payload is not text");
        let long: Box<dyn std::any::Any + Send> = Box::new("x".repeat(MESSAGE_LIMIT_BYTES * 2));
        assert!(panic_message(long.as_ref()).len() <= MESSAGE_LIMIT_BYTES);
    }

    #[test]
    fn diagnostics_rotation_keeps_two_bounded_files() {
        let dir = temp_dir("rotation");
        let mut writer = RotatingWriter::new(&dir, 16).expect("writer");
        writer.write_all(b"first-entry\n").expect("first");
        writer.write_all(b"second-entry\n").expect("second");
        writer.write_all(b"third-entry\n").expect("third");
        writer.flush().expect("flush");

        let files = fs::read_dir(&dir).expect("read logs").count();
        assert_eq!(files, 2);
        assert!(fs::metadata(dir.join("desktop.log")).unwrap().len() <= 16);
        assert!(
            fs::metadata(dir.join("desktop.previous.log"))
                .unwrap()
                .len()
                <= 16
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostics_frontend_fields_are_capped() {
        assert!(
            capped(&"x".repeat(MESSAGE_LIMIT_BYTES + 100), MESSAGE_LIMIT_BYTES).len()
                <= MESSAGE_LIMIT_BYTES
        );
        assert!(capped("hello עוÜÝ", 10).len() <= 10);
    }

    #[test]
    fn diagnostics_writer_creation_failure_is_recoverable() {
        let root = temp_dir("failure");
        fs::write(&root, b"not a directory").expect("fixture");
        assert!(RotatingWriter::new(&root.join("logs"), 16).is_err());
        let _ = fs::remove_file(root);
    }
}
