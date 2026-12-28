//! Native builds: exactly what the core used before the platform layer existed.

pub mod rt {
    pub use tokio::spawn;
    pub use tokio::task::{spawn_blocking, spawn_local, JoinHandle};
    pub use tokio::time::{sleep, sleep_until, timeout, Instant};
}

pub mod time {
    /// The wall clock.
    pub fn now() -> std::time::SystemTime {
        std::time::SystemTime::now()
    }
}

pub mod fs {
    use std::path::Path;

    pub use std::fs::{create_dir_all, metadata, read, read_dir, read_to_string, remove_dir_all, remove_file, rename, File, OpenOptions};

    /// Like `std::fs::write`, for the files the core keeps in its data directory (the wrapped
    /// key, media still arriving, small state files): only the owner may read them, where the
    /// OS has file modes. Exports to a place the user chose do not go through here.
    pub fn write(p: impl AsRef<Path>, data: impl AsRef<[u8]>) -> std::io::Result<()> {
        use std::io::Write;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options.open(p.as_ref())?;
        // The mode above is only for a new file: one an older version left keeps its own.
        super::super::restrict_to_owner(p.as_ref());
        f.write_all(data.as_ref())
    }

    pub fn exists(p: impl AsRef<Path>) -> bool {
        p.as_ref().exists()
    }

    pub fn is_file(p: impl AsRef<Path>) -> bool {
        p.as_ref().is_file()
    }

    pub fn is_dir(p: impl AsRef<Path>) -> bool {
        p.as_ref().is_dir()
    }
}

/// Asynchronous file access (tokio's blocking-pool backed `fs`).
pub use tokio::fs as afs;

pub mod http {
    use std::time::Duration;

    /// A client that never follows redirects, with connect and total timeouts.
    /// On the current route (crate::proxy): through the user's proxy when it is on.
    pub fn client_builder(connect: Duration, total: Duration) -> reqwest::ClientBuilder {
        client_builder_on(&crate::proxy::current(), connect, total)
    }

    pub fn client_builder_on(route: &crate::proxy::Route, connect: Duration, total: Duration) -> reqwest::ClientBuilder {
        crate::proxy::route_client(builder(connect, total), route, false)
    }

    /// For what is not the Dialog server (the assistant's providers and connectors): like
    /// [`client_builder`], but an address of this very device is not asked of the proxy.
    pub fn outside_client_builder(connect: Duration, total: Duration) -> reqwest::ClientBuilder {
        crate::proxy::route_client(builder(connect, total), &crate::proxy::current(), true)
    }

    fn builder(connect: Duration, total: Duration) -> reqwest::ClientBuilder {
        reqwest::Client::builder().connect_timeout(connect).timeout(total).redirect(reqwest::redirect::Policy::none())
    }

    /// Per-request settings the browser needs (none here: the client has them).
    pub fn request(rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        rb
    }

    /// Reads a response body piece by piece.
    pub struct Chunks(reqwest::Response);

    impl Chunks {
        pub fn new(resp: reqwest::Response) -> Self {
            Self(resp)
        }

        pub async fn next(&mut self) -> reqwest::Result<Option<bytes::Bytes>> {
            self.0.chunk().await
        }
    }

    pub fn is_connect(e: &reqwest::Error) -> bool {
        e.is_connect()
    }
}
