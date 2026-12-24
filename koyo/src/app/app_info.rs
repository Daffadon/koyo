use std::fmt::Write as _;
use std::fs::File;
use std::io::Read;
use std::sync::{Once, OnceLock};
use std::thread::available_parallelism;

use sha2::{Digest, Sha256};

static EXECUTABLE_CHECKSUM: OnceLock<String> = OnceLock::new();
static CRYPTO_PROVIDER: Once = Once::new();
static USER_AGENT: OnceLock<String> = OnceLock::new();

pub(crate) const NAME: &str = "Koyo";
pub(crate) const APP_ID: &str = "koyo";
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Tokio drives network I/O and timers; synchronous drivers already hand work
/// to `spawn_blocking`. Keeping the async pool small avoids one worker stack
/// per CPU core on many-core machines.
const MAX_RUNTIME_WORKERS: usize = 4;

pub(crate) fn runtime_worker_threads() -> usize {
    available_parallelism()
        .map(|count| count.get().min(MAX_RUNTIME_WORKERS))
        .unwrap_or(2)
}

/// Log a final line and terminate without running destructors. Window teardown
/// can block on Tokio's blocking pool (SQLite/Oracle workers) and leave
/// koyo.exe locked, so callers persist state before invoking this.
pub(crate) fn exit_process(reason: &str) -> ! {
    log::info!("{NAME} {VERSION} {reason}");
    std::process::exit(0);
}

/// User agent for outbound HTTP requests (updates and AI providers).
pub(crate) fn user_agent() -> &'static str {
    USER_AGENT.get_or_init(|| format!("{NAME}/{VERSION}"))
}

/// Prefer the hybrid X25519MLKEM768 key exchange whenever a TLS peer supports
/// it. This is idempotent because tests create clients without going through
/// `main`.
pub(crate) fn ensure_crypto_provider() {
    CRYPTO_PROVIDER.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

/// SHA-256 of the running executable. The value identifies the exact binary,
/// not just the source revision.
pub(crate) fn executable_checksum() -> String {
    EXECUTABLE_CHECKSUM
        .get_or_init(|| match executable_checksum_inner() {
            Ok(checksum) => checksum,
            Err(error) => format!("Unavailable: {error}"),
        })
        .clone()
}

fn executable_checksum_inner() -> Result<String, String> {
    let path = std::env::current_exe()
        .map_err(|error| format!("could not locate the executable: {error}"))?;
    let mut file =
        File::open(&path).map_err(|error| format!("could not read the executable: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("could not read the executable: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut checksum = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(checksum, "{byte:02x}");
    }
    Ok(checksum)
}

#[cfg(test)]
mod tests {
    use super::{MAX_RUNTIME_WORKERS, executable_checksum, runtime_worker_threads};

    #[test]
    fn runtime_worker_threads_stays_bounded() {
        let workers = runtime_worker_threads();
        assert!(workers >= 1);
        assert!(workers <= MAX_RUNTIME_WORKERS);
    }

    #[test]
    fn executable_checksum_is_lowercase_hex() {
        let checksum = executable_checksum();
        assert_eq!(checksum.len(), 64);
        assert!(
            checksum
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
    }
}
