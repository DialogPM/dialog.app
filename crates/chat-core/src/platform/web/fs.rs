//! The core's files in the browser.
//!
//! A browser has no synchronous file system the core could use like `std::fs` (the Origin
//! Private File System only opens files asynchronously). The files the core keeps next to its
//! database (the password-wrapped key `chat.db.lock`, the profile registry, the remote-wipe
//! file, media that the core already encrypted with its media key, ...) are therefore stored
//! as rows of one SQLite database, `files.db`, which itself lives on OPFS through the same
//! synchronous VFS as the account databases (web/mod.rs). Writes are transactional: a crash
//! never leaves half a file.
//!
//! The files hold exactly what the native apps write to disk, at the same level of protection:
//! nothing the core keeps encrypted on disk is stored in clear here. The database is not
//! encrypted itself because it is needed before any password is known (the profile list).
//! The exception is a file the user just picked, or is about to download (crates/chat-web):
//! it is here in the clear until it is used. `secure_delete` overwrites what is deleted.
//!
//! Paths are plain strings with `/`. Directories are rows too (`dir = 1`); writing a file
//! creates its missing parent directories.

use std::cell::RefCell;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

thread_local! {
    static FILES: RefCell<Option<Connection>> = const { RefCell::new(None) };
}

/// Opens (or creates) the file store at `db_path` (an OPFS path, see web/mod.rs).
pub fn init(db_path: &str, vfs: &str) -> rusqlite::Result<()> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_CREATE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags_and_vfs(db_path, flags, vfs)?;
    conn.execute_batch(
        "PRAGMA journal_mode = TRUNCATE; PRAGMA synchronous = FULL; PRAGMA secure_delete = ON;
         CREATE TABLE IF NOT EXISTS entries (
             path  TEXT PRIMARY KEY,
             dir   INTEGER NOT NULL,
             data  BLOB,
             mtime INTEGER NOT NULL
         );",
    )?;
    FILES.with(|f| *f.borrow_mut() = Some(conn));
    Ok(())
}

fn with<R>(f: impl FnOnce(&Connection) -> io::Result<R>) -> io::Result<R> {
    FILES.with(|c| match c.borrow().as_ref() {
        Some(conn) => f(conn),
        None => Err(io::Error::other("file store not opened")),
    })
}

fn sql(e: rusqlite::Error) -> io::Error {
    io::Error::other(e.to_string())
}

fn not_found(p: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("{p}: no such file or directory"))
}

fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

/// `a/./b//c/` -> `/a/b/c`. `..` is refused (the core never builds such paths).
fn norm(p: impl AsRef<Path>) -> io::Result<String> {
    let s = p.as_ref().to_string_lossy();
    let mut parts = Vec::new();
    for c in s.split('/') {
        match c {
            "" | "." => {}
            ".." => return Err(io::Error::new(io::ErrorKind::InvalidInput, "'..' in a path")),
            c => parts.push(c),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn parent(p: &str) -> Option<&str> {
    if p == "/" {
        return None;
    }
    Some(match p.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &p[..i],
    })
}

fn kind(conn: &Connection, p: &str) -> io::Result<Option<bool>> {
    if p == "/" {
        return Ok(Some(true));
    }
    conn.query_row("SELECT dir FROM entries WHERE path = ?1", [p], |r| r.get::<_, bool>(0)).optional().map_err(sql)
}

fn mkdirs(conn: &Connection, p: &str) -> io::Result<()> {
    let mut cur = Some(p);
    while let Some(d) = cur {
        if d == "/" {
            break;
        }
        match kind(conn, d)? {
            Some(true) => break,
            Some(false) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{d}: is a file"))),
            None => {
                conn.execute("INSERT INTO entries (path, dir, data, mtime) VALUES (?1, 1, NULL, ?2)", params![d, now_ms()]).map_err(sql)?;
            }
        }
        cur = parent(d);
    }
    Ok(())
}

pub fn create_dir_all(p: impl AsRef<Path>) -> io::Result<()> {
    let p = norm(p)?;
    with(|c| mkdirs(c, &p))
}

pub fn write(p: impl AsRef<Path>, data: impl AsRef<[u8]>) -> io::Result<()> {
    let p = norm(p)?;
    with(|c| {
        if kind(c, &p)? == Some(true) {
            return Err(io::Error::new(io::ErrorKind::IsADirectory, format!("{p}: is a directory")));
        }
        if let Some(dir) = parent(&p) {
            mkdirs(c, dir)?;
        }
        c.execute(
            "INSERT INTO entries (path, dir, data, mtime) VALUES (?1, 0, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET data = excluded.data, mtime = excluded.mtime",
            params![p, data.as_ref(), now_ms()],
        )
        .map_err(sql)?;
        Ok(())
    })
}

pub fn read(p: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let p = norm(p)?;
    with(|c| {
        c.query_row("SELECT data FROM entries WHERE path = ?1 AND dir = 0", [&p], |r| r.get::<_, Option<Vec<u8>>>(0))
            .optional()
            .map_err(sql)?
            .map(|d| d.unwrap_or_default())
            .ok_or_else(|| not_found(&p))
    })
}

pub fn read_to_string(p: impl AsRef<Path>) -> io::Result<String> {
    String::from_utf8(read(p)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn remove_file(p: impl AsRef<Path>) -> io::Result<()> {
    let p = norm(p)?;
    with(|c| match c.execute("DELETE FROM entries WHERE path = ?1 AND dir = 0", [&p]).map_err(sql)? {
        0 => Err(not_found(&p)),
        _ => Ok(()),
    })
}

/// Rows strictly inside directory `p`, at any depth.
const UNDER: &str = "substr(path, 1, length(?1) + 1) = (CASE WHEN ?1 = '/' THEN '/' ELSE ?1 || '/' END) AND path != '/'";

pub fn remove_dir_all(p: impl AsRef<Path>) -> io::Result<()> {
    let p = norm(p)?;
    with(|c| {
        if kind(c, &p)? != Some(true) {
            return Err(not_found(&p));
        }
        c.execute(&format!("DELETE FROM entries WHERE path = ?1 OR ({UNDER})"), [&p]).map_err(sql)?;
        Ok(())
    })
}

pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let (from, to) = (norm(from)?, norm(to)?);
    with(|c| {
        let Some(is_dir) = kind(c, &from)? else { return Err(not_found(&from)) };
        if from == to {
            return Ok(());
        }
        if let Some(dir) = parent(&to) {
            mkdirs(c, dir)?;
        }
        let tx = c.unchecked_transaction().map_err(sql)?;
        if is_dir {
            tx.execute(&format!("DELETE FROM entries WHERE path = ?1 OR ({UNDER})"), [&to]).map_err(sql)?;
            tx.execute(
                &format!("UPDATE entries SET path = ?2 || substr(path, length(?1) + 1) WHERE path = ?1 OR ({UNDER})"),
                params![from, to],
            )
            .map_err(sql)?;
        } else {
            if kind(&tx, &to)? == Some(true) {
                return Err(io::Error::new(io::ErrorKind::IsADirectory, format!("{to}: is a directory")));
            }
            tx.execute("DELETE FROM entries WHERE path = ?1", [&to]).map_err(sql)?;
            tx.execute("UPDATE entries SET path = ?2, mtime = ?3 WHERE path = ?1", params![from, to, now_ms()]).map_err(sql)?;
        }
        tx.commit().map_err(sql)
    })
}

pub fn exists(p: impl AsRef<Path>) -> bool {
    norm(p).ok().is_some_and(|p| with(|c| kind(c, &p)).ok().flatten().is_some())
}

pub fn is_file(p: impl AsRef<Path>) -> bool {
    norm(p).ok().is_some_and(|p| with(|c| kind(c, &p)).ok().flatten() == Some(false))
}

pub fn is_dir(p: impl AsRef<Path>) -> bool {
    norm(p).ok().is_some_and(|p| with(|c| kind(c, &p)).ok().flatten() == Some(true))
}

#[derive(Debug, Clone)]
pub struct Metadata {
    dir: bool,
    len: u64,
    mtime: i64,
}

impl Metadata {
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_file(&self) -> bool {
        !self.dir
    }

    pub fn is_dir(&self) -> bool {
        self.dir
    }

    pub fn modified(&self) -> io::Result<SystemTime> {
        Ok(UNIX_EPOCH + Duration::from_millis(self.mtime.max(0) as u64))
    }
}

pub fn metadata(p: impl AsRef<Path>) -> io::Result<Metadata> {
    let p = norm(p)?;
    if p == "/" {
        return Ok(Metadata { dir: true, len: 0, mtime: 0 });
    }
    with(|c| {
        c.query_row("SELECT dir, COALESCE(length(data), 0), mtime FROM entries WHERE path = ?1", [&p], |r| {
            Ok(Metadata { dir: r.get(0)?, len: r.get::<_, i64>(1)? as u64, mtime: r.get(2)? })
        })
        .optional()
        .map_err(sql)?
        .ok_or_else(|| not_found(&p))
    })
}

pub struct DirEntry {
    path: PathBuf,
    meta: Metadata,
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn file_name(&self) -> std::ffi::OsString {
        self.path.file_name().map(|n| n.to_os_string()).unwrap_or_default()
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        Ok(self.meta.clone())
    }

    pub fn file_type(&self) -> io::Result<Metadata> {
        Ok(self.meta.clone())
    }
}

/// The entries directly inside directory `p` (like `std::fs::read_dir`, a snapshot).
pub fn read_dir(p: impl AsRef<Path>) -> io::Result<std::vec::IntoIter<io::Result<DirEntry>>> {
    let p = norm(p)?;
    with(|c| {
        if kind(c, &p)? != Some(true) {
            return Err(not_found(&p));
        }
        let mut st = c
            .prepare(&format!(
                "SELECT path, dir, COALESCE(length(data), 0), mtime FROM entries
                 WHERE ({UNDER}) AND instr(substr(path, length(?1) + 2), '/') = 0"
            ))
            .map_err(sql)?;
        let rows = st
            .query_map([&p], |r| {
                Ok(DirEntry {
                    path: PathBuf::from(r.get::<_, String>(0)?),
                    meta: Metadata { dir: r.get(1)?, len: r.get::<_, i64>(2)? as u64, mtime: r.get(3)? },
                })
            })
            .map_err(sql)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(Ok(r.map_err(sql)?));
        }
        Ok(out.into_iter())
    })
}

/// A file opened for reading and/or writing. Its content is held in memory while open;
/// written back on `flush`, `sync_all` and drop.
pub struct File {
    path: String,
    buf: Cursor<Vec<u8>>,
    dirty: bool,
}

impl File {
    pub fn open(p: impl AsRef<Path>) -> io::Result<File> {
        OpenOptions::new().read(true).open(p)
    }

    pub fn create(p: impl AsRef<Path>) -> io::Result<File> {
        OpenOptions::new().write(true).create(true).truncate(true).open(p)
    }

    pub fn options() -> OpenOptions {
        OpenOptions::new()
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        Ok(Metadata { dir: false, len: self.buf.get_ref().len() as u64, mtime: now_ms() })
    }

    pub fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.buf.get_mut().resize(len as usize, 0);
        self.dirty = true;
        Ok(())
    }

    pub fn sync_all(&mut self) -> io::Result<()> {
        self.flush()
    }
}

impl Read for File {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.buf.read(out)
    }
}

impl Seek for File {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.buf.seek(pos)
    }
}

impl Write for File {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.dirty = true;
        self.buf.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.dirty {
            write(&self.path, self.buf.get_ref())?;
            self.dirty = false;
        }
        Ok(())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            log::warn!("{}: {e}", self.path);
        }
    }
}

#[derive(Default, Clone)]
pub struct OpenOptions {
    write: bool,
    create: bool,
    truncate: bool,
    append: bool,
}

impl OpenOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(&mut self, _: bool) -> &mut Self {
        self
    }

    pub fn write(&mut self, v: bool) -> &mut Self {
        self.write = v;
        self
    }

    pub fn append(&mut self, v: bool) -> &mut Self {
        self.append = v;
        self.write |= v;
        self
    }

    pub fn create(&mut self, v: bool) -> &mut Self {
        self.create = v;
        self
    }

    pub fn truncate(&mut self, v: bool) -> &mut Self {
        self.truncate = v;
        self
    }

    pub fn open(&self, p: impl AsRef<Path>) -> io::Result<File> {
        let path = norm(p)?;
        let data = match read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.create => Vec::new(),
            Err(e) => return Err(e),
        };
        let data = if self.truncate { Vec::new() } else { data };
        let mut buf = Cursor::new(data);
        if self.append {
            buf.seek(SeekFrom::End(0))?;
        }
        // A new or truncated file exists from now on, like on a disk.
        let dirty = self.write && (self.truncate || self.create);
        let mut f = File { path, buf, dirty };
        if dirty {
            f.flush()?;
        }
        Ok(f)
    }
}
