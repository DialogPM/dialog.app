//! The browser (wasm32-unknown-unknown): the core runs in a dedicated Web Worker
//! (crates/chat-web, app/src/lib/web).
//!
//! Storage: SQLite (SQLite3MultipleCiphers, compiled into the wasm module by sqlite-wasm-rs)
//! on the Origin Private File System through the "opfs-sahpool" VFS (sqlite-wasm-vfs). That
//! VFS keeps a pool of OPFS sync access handles, so SQLite's synchronous file I/O works in a
//! worker without SharedArrayBuffer (no COOP/COEP headers needed). An account database is
//! opened through "multipleciphers-opfs-sahpool": every page is encrypted with the account's
//! random database key, which is itself kept only wrapped by the password-derived key
//! (engine/local_lock.rs), exactly as on the desktop. OPFS handles are exclusive: only one
//! tab can hold the store (the page checks with a Web Lock first, app/src/lib/web).

pub mod fs;
pub mod rt;
pub mod ws;

/// The VFS that stores files on OPFS (registered by [`install`]).
pub const VFS: &str = "opfs-sahpool";
/// The same VFS with SQLite3MultipleCiphers encryption on top (created on first use).
pub const ENCRYPTED_VFS: &str = "multipleciphers-opfs-sahpool";

/// Registers the OPFS VFS (directory `dir` of the origin's private file system) and opens the
/// file store (web/fs.rs). Must run before the core starts.
pub async fn install(dir: &str) -> Result<(), String> {
    use sqlite_wasm_vfs::sahpool::{install as install_sahpool, OpfsSAHPoolCfgBuilder};
    let cfg = OpfsSAHPoolCfgBuilder::new().vfs_name(VFS).directory(dir).initial_capacity(24).build();
    let util = install_sahpool::<sqlite_wasm_rs::WasmOsCallback>(&cfg, false)
        .await
        .map_err(|e| format!("storage: {e}"))?;
    // Every profile needs two handles (database and journal), the file store two more.
    util.reserve_minimum_capacity(24).await.map_err(|e| format!("storage: {e}"))?;
    fs::init("/files.db", VFS).map_err(|e| format!("file store: {e}"))?;
    Ok(())
}

pub mod time {
    /// The wall clock (`SystemTime::now()` itself panics on wasm32-unknown-unknown).
    pub fn now() -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(js_sys::Date::now() as u64)
    }
}

/// HTTP through the browser's `fetch`.
pub mod http {
    use std::pin::Pin;
    use std::time::Duration;

    use futures_util::{Stream, StreamExt};

    /// `fetch` follows redirects itself (and drops the Authorization header when one leads
    /// to another origin); timeouts are set per request ([`request`]).
    pub fn client_builder(_connect: Duration, _total: Duration) -> reqwest::ClientBuilder {
        reqwest::Client::builder()
    }

    pub fn outside_client_builder(connect: Duration, total: Duration) -> reqwest::ClientBuilder {
        client_builder(connect, total)
    }

    /// Default total timeout of a request, and no cookies or other ambient credentials.
    pub fn request(rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        rb.timeout(Duration::from_secs(60)).fetch_credentials_omit()
    }

    type Body = Pin<Box<dyn Stream<Item = reqwest::Result<bytes::Bytes>>>>;

    pub struct Chunks(Body);

    impl Chunks {
        pub fn new(resp: reqwest::Response) -> Self {
            Self(Box::pin(resp.bytes_stream()))
        }

        pub async fn next(&mut self) -> reqwest::Result<Option<bytes::Bytes>> {
            self.0.next().await.transpose()
        }
    }

    /// The browser does not say why a request failed.
    pub fn is_connect(e: &reqwest::Error) -> bool {
        !e.is_timeout() && !e.is_status() && !e.is_decode()
    }
}

/// Asynchronous file access: the store is synchronous (and quick), so these just wrap it.
pub mod afs {
    use std::io;
    use std::path::Path;

    pub async fn read(p: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        super::fs::read(p)
    }

    pub async fn write(p: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
        super::fs::write(p, data)
    }

    pub async fn remove_file(p: impl AsRef<Path>) -> io::Result<()> {
        super::fs::remove_file(p)
    }

    pub async fn metadata(p: impl AsRef<Path>) -> io::Result<super::fs::Metadata> {
        super::fs::metadata(p)
    }
}
