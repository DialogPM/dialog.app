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

    pub use std::fs::{create_dir_all, metadata, read, read_dir, read_to_string, remove_dir_all, remove_file, rename, write, File, OpenOptions};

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
    pub fn client_builder(connect: Duration, total: Duration) -> reqwest::ClientBuilder {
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
