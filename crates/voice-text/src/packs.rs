//! The language packs: which languages there are, and getting their files onto the device, checking
//! them and deleting them.
//!
//! A pack is one file for one or a few languages. Two small files are needed by all of them and
//! come with the first one ([`SHARED`]). They are published compressed; a file is on the device
//! once it is unpacked under its own name, and it is unpacked only when it is, byte for byte, the
//! one named here. A download that was broken off leaves a ".part" file and goes on from there.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{err, Result};

/// Where the packs are downloaded from: this address, then the name of the file.
///
/// TO BE REPLACED BY OUR OWN HOSTING BEFORE RELEASE. For the trial it is the place where the
/// library's author publishes them, at one fixed revision, so that the files do not change.
pub const BASE_URL: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/";

pub struct File {
    /// Its name once unpacked; ".gz" is added to download it.
    pub name: &'static str,
    /// Size and SHA-256 of what is downloaded (the .gz).
    pub size: u64,
    pub sha256: &'static str,
}

pub struct Pack {
    pub file: File,
    pub langs: &'static [Lang],
}

pub struct Lang {
    /// The app's code of the language.
    pub code: &'static str,
    /// The code inside the pack.
    pub model: &'static str,
    /// The language's own name for itself.
    pub name: &'static str,
}

const fn pack(name: &'static str, size: u64, sha256: &'static str, langs: &'static [Lang]) -> Pack {
    Pack { file: File { name, size, sha256 }, langs }
}

const fn l(code: &'static str, name: &'static str) -> Lang {
    Lang { code, model: code, name }
}

const fn as_in_pack(code: &'static str, model: &'static str, name: &'static str) -> Lang {
    Lang { code, model, name }
}

/// Tells speech from silence, and puts line breaks into longer texts.
pub const VAD: File = File { name: "silero_vad.onnx", size: 1936861, sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13" };
pub const PARAGRAPHS: File = File { name: "tinypar.tpar", size: 714826, sha256: "cc84c450dd4e4fd84932e09f1e4154cced22ce2026a2e949d26ceeca072a4d50" };
pub const SHARED: [&File; 2] = [&VAD, &PARAGRAPHS];

/// A language that is in several packs is downloaded with the first of them.
pub const PACKS: &[Pack] = &[
    pack("ro-sq.tzf", 36809390, "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91", &[l("ro", "Română"), l("sq", "Shqip")]),
    pack(
        "en-es-it-pt.tzf",
        32201841,
        "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
        &[l("en", "English"), l("es", "Español"), l("it", "Italiano"), l("pt", "Português")],
    ),
    pack("fr-de.tzf", 32274593, "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226", &[l("fr", "Français"), l("de", "Deutsch")]),
    pack("en-ru-uk.tzf", 33400935, "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53", &[l("en", "English"), l("ru", "Русский"), l("uk", "Українська")]),
    pack("hu-fi-et.tzf", 37774766, "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353", &[l("hu", "Magyar"), l("fi", "Suomi"), l("et", "Eesti")]),
    pack(
        "bg-sr-hr-bs-sl-mk.tzf",
        36792910,
        "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189",
        &[
            l("bg", "Български"),
            as_in_pack("sr-Latn", "sr_latn", "Srpski"),
            l("sr", "Српски"),
            l("hr", "Hrvatski"),
            l("bs", "Bosanski"),
            l("sl", "Slovenščina"),
            l("mk", "Македонски"),
        ],
    ),
    pack("pl-cs-sk.tzf", 31813763, "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd", &[l("pl", "Polski"), l("cs", "Čeština"), l("sk", "Slovenčina")]),
    pack(
        "nl-sv-no-da-is-af.tzf",
        38278216,
        "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234",
        &[
            l("nl", "Nederlands"),
            l("sv", "Svenska"),
            as_in_pack("nb", "no-Bokmål", "Norsk bokmål"),
            as_in_pack("nn", "no-Nynorsk", "Norsk nynorsk"),
            l("da", "Dansk"),
            l("is", "Íslenska"),
            l("af", "Afrikaans"),
        ],
    ),
    pack("el.tzf", 35845004, "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361", &[l("el", "Ελληνικά")]),
    pack("lt-lv.tzf", 36807639, "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991", &[l("lt", "Lietuvių"), l("lv", "Latviešu")]),
    pack("be.tzf", 36771925, "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744", &[l("be", "Беларуская")]),
    pack("tr-az.tzf", 31313496, "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78", &[l("tr", "Türkçe"), l("az", "Azərbaycanca")]),
    pack("ar.tzf", 31288180, "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3", &[l("ar", "العربية")]),
    pack("fa.tzf", 35815690, "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f", &[l("fa", "فارسی")]),
    pack("he.tzf", 37799563, "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365", &[l("he", "עברית")]),
    pack("hi-mr-ur.tzf", 31845582, "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed", &[l("hi", "हिन्दी"), l("mr", "मराठी"), l("ur", "اردو")]),
    pack("bn.tzf", 35834382, "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791", &[l("bn", "বাংলা")]),
    pack(
        "ta-te-kn-ml.tzf",
        38749394,
        "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853",
        &[l("ta", "தமிழ்"), l("te", "తెలుగు"), l("kn", "ಕನ್ನಡ"), l("ml", "മലയാളം")],
    ),
    pack(
        "gu-bn-pa-si-or-as.tzf",
        38290793,
        "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d",
        &[l("gu", "ગુજરાતી"), l("pa", "ਪੰਜਾਬੀ"), l("si", "සිංහල"), l("or", "ଓଡ଼ିଆ"), l("as", "অসমীয়া")],
    ),
    pack("id-ms.tzf", 31307736, "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac", &[l("id", "Bahasa Indonesia"), l("ms", "Bahasa Melayu")]),
    pack("vi.tzf", 36794068, "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe", &[l("vi", "Tiếng Việt")]),
    pack("th-lo.tzf", 36804870, "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8", &[l("th", "ไทย"), l("lo", "ລາວ")]),
    pack("zh.tzf", 37248428, "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59", &[as_in_pack("zh", "zh-Hans", "简体中文"), l("zh-Hant", "繁體中文")]),
    pack("yue.tzf", 39728127, "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e", &[l("yue", "粵語")]),
    pack("ja.tzf", 38764152, "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7", &[l("ja", "日本語")]),
    pack("ko.tzf", 37771646, "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0", &[l("ko", "한국어")]),
    pack("en-km.tzf", 30127841, "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590", &[l("km", "ខ្មែរ"), l("en", "English")]),
    pack("my.tzf", 35838550, "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce", &[l("my", "မြန်မာ")]),
    pack("uz.tzf", 34192838, "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546", &[as_in_pack("uz", "uz-Latn", "Oʻzbekcha")]),
    pack("kk-ky.tzf", 37766858, "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12", &[l("kk", "Қазақша"), l("ky", "Кыргызча")]),
    pack("tg.tzf", 36742394, "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69", &[l("tg", "Тоҷикӣ")]),
    pack("tk.tzf", 36778359, "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967", &[l("tk", "Türkmençe")]),
    pack("tt-ba.tzf", 37754681, "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052", &[l("tt", "Татарча"), l("ba", "Башҡортса")]),
    pack("mn.tzf", 36715471, "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295", &[l("mn", "Монгол")]),
    pack("ka-hy.tzf", 36813389, "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b", &[l("ka", "ქართული"), l("hy", "Հայերեն")]),
    pack("ku.tzf", 36787158, "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8", &[as_in_pack("ku", "ku-Kurmanji", "Kurdî (Kurmancî)"), as_in_pack("ckb", "ku-Sorani", "کوردی (سۆرانی)")]),
    pack("am.tzf", 36730123, "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827", &[l("am", "አማርኛ")]),
];

fn installed(dir: &Path, f: &File) -> bool {
    dir.join(f.name).is_file()
}

/// The pack to use for a language: one that is on the device, else the one to download.
pub fn pack_of(dir: &Path, code: &str) -> Option<(&'static Pack, &'static Lang)> {
    let mut with = PACKS.iter().filter_map(|p| p.langs.iter().find(|l| l.code == code).map(|l| (p, l)));
    let first = with.next()?;
    if installed(dir, &first.0.file) {
        return Some(first);
    }
    Some(with.find(|(p, _)| installed(dir, &p.file)).unwrap_or(first))
}

/// Where the files for recognizing a language are: "no_pack" when they are not all here.
pub struct Paths {
    pub pack: PathBuf,
    pub model_lang: &'static str,
    pub vad: PathBuf,
    pub paragraphs: PathBuf,
}

pub fn paths(dir: &Path, code: &str) -> Result<Paths> {
    match pack_of(dir, code) {
        Some((p, lang)) if installed(dir, &p.file) && SHARED.iter().all(|f| installed(dir, f)) => {
            Ok(Paths { pack: dir.join(p.file.name), model_lang: lang.model, vad: dir.join(VAD.name), paragraphs: dir.join(PARAGRAPHS.name) })
        }
        _ => err("no_pack", format!("the language {code:?} is not on this device")),
    }
}

/// What the settings show: every language with its pack, and what is on the device.
pub fn catalog(dir: &Path) -> Value {
    let on_disk = |f: &File| fs::metadata(dir.join(f.name)).map(|m| m.len()).unwrap_or(0);
    let ready = SHARED.iter().all(|f| installed(dir, f));
    let missing: u64 = SHARED.iter().filter(|f| !installed(dir, f)).map(|f| f.size).sum();
    let packs: Vec<Value> = PACKS
        .iter()
        .map(|p| {
            json!({
                "id": p.file.name,
                "size": p.file.size + missing,
                "installed": ready && installed(dir, &p.file),
                "on_disk": on_disk(&p.file),
                "partial": fs::metadata(part(dir, &p.file)).map(|m| m.len()).unwrap_or(0),
                "langs": p.langs.iter().map(|l| json!({ "code": l.code, "name": l.name })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "packs": packs, "shared_on_disk": SHARED.iter().map(|f| on_disk(f)).sum::<u64>() })
}

fn find(id: &str) -> Result<&'static Pack> {
    PACKS.iter().find(|p| p.file.name == id).map_or_else(|| err("not_found", "no such language pack"), Ok)
}

fn part(dir: &Path, f: &File) -> PathBuf {
    dir.join(format!("{}.gz.part", f.name))
}

/// Deletes a pack, and what every pack needs with the last one.
pub fn delete(dir: &Path, id: &str) -> Result<()> {
    let p = find(id)?;
    remove(&dir.join(p.file.name))?;
    remove(&part(dir, &p.file))?;
    if !PACKS.iter().any(|p| installed(dir, &p.file)) {
        for f in SHARED {
            remove(&dir.join(f.name))?;
            remove(&part(dir, f))?;
        }
    }
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => storage(e),
        _ => Ok(()),
    }
}

fn storage<T>(e: std::io::Error) -> Result<T> {
    err(if e.kind() == std::io::ErrorKind::StorageFull { "no_space" } else { "storage" }, e)
}

/// Downloads a pack and whatever else it needs. `progress` gets the bytes received and the total.
/// Dropping the future stops it; what was received stays for the next time.
pub async fn download(client: &reqwest::Client, base: &str, dir: &Path, id: &str, progress: impl Fn(u64, u64)) -> Result<()> {
    let p = find(id)?;
    fs::create_dir_all(dir).or_else(storage)?;
    // The pack last: it is what makes the language available.
    let files: Vec<&File> = SHARED.into_iter().chain([&p.file]).filter(|f| !installed(dir, f)).collect();
    fetch_all(client, base, dir, &files, progress).await
}

async fn fetch_all(client: &reqwest::Client, base: &str, dir: &Path, files: &[&File], progress: impl Fn(u64, u64)) -> Result<()> {
    let total = files.iter().map(|f| f.size).sum();
    let mut before = 0;
    for &f in files {
        fetch(client, base, dir, f, |n| progress(before + n, total)).await?;
        let (from, to, sha256) = (part(dir, f), dir.join(f.name), f.sha256.to_string());
        let size = f.size;
        match tokio::task::spawn_blocking(move || check_and_unpack(&from, &to, size, &sha256)).await {
            Ok(done) => done?,
            Err(e) => return err("internal", e),
        }
        before += f.size;
    }
    progress(total, total);
    Ok(())
}

/// Longest wait for the next piece of a file.
const STALLED: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// Gets the rest of a file into its ".part".
async fn fetch(client: &reqwest::Client, base: &str, dir: &Path, f: &File, progress: impl Fn(u64)) -> Result<()> {
    let path = part(dir, f);
    let mut have = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if have > f.size {
        remove(&path)?;
        have = 0;
    }
    progress(have);
    if have == f.size {
        return Ok(());
    }
    let mut resp = request(client, &format!("{base}{}.gz", f.name), have).await?;
    // A server that does not take up where it stopped sends everything again.
    let go_on = have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if !go_on {
        have = 0;
    }
    // Written in place, not by a background task: a download that is stopped leaves nothing being
    // written behind the back of the next one.
    let mut file = fs::OpenOptions::new().create(true).append(true).open(&path).or_else(storage)?;
    if !go_on {
        file.set_len(0).or_else(storage)?;
    }
    let mut told = Instant::now();
    loop {
        let piece = match tokio::time::timeout(STALLED, resp.chunk()).await {
            Ok(Ok(Some(b))) => b,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return network(e),
            Err(_) => return network("no answer"),
        };
        have += piece.len() as u64;
        if have > f.size {
            drop(file);
            remove(&path)?;
            return err("damaged", "the file is larger than it should be");
        }
        file.write_all(&piece).or_else(storage)?;
        if told.elapsed() >= PROGRESS_EVERY {
            told = Instant::now();
            progress(have);
        }
    }
    file.sync_all().or_else(storage)?;
    if have < f.size {
        return network("the connection was closed early");
    }
    progress(have);
    Ok(())
}

fn network<T>(e: impl std::fmt::Display) -> Result<T> {
    err("network", e)
}

/// Asks for a file from byte `from` on. The app's HTTP client follows no redirects by itself; here
/// they are followed (file hosts use them), but never from https to anything else.
async fn request(client: &reqwest::Client, url: &str, from: u64) -> Result<reqwest::Response> {
    let mut url = reqwest::Url::parse(url).or_else(network)?;
    for _ in 0..5 {
        let mut req = client.get(url.clone());
        if from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
        }
        let resp = match tokio::time::timeout(STALLED, req.send()).await {
            Ok(r) => r.or_else(network)?,
            Err(_) => return network("no answer"),
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let next = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).and_then(|v| url.join(v).ok());
        match next {
            Some(next) if status.is_redirection() && may_follow(&url, &next) => url = next,
            _ => return network(status),
        }
    }
    network("too many redirects")
}

fn may_follow(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    to.scheme() == "https" || (from.scheme() == "http" && to.scheme() == "http")
}

/// Unpacks a downloaded file if it is the right one. A wrong one is deleted.
fn check_and_unpack(from: &Path, to: &Path, size: u64, sha256: &str) -> Result<()> {
    let mut file = fs::File::open(from).or_else(storage)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        match file.read(&mut buf).or_else(storage)? {
            0 => break,
            n => hash.update(&buf[..n]),
        }
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != sha256 {
        remove(from)?;
        return err("damaged", "the file is not the expected one");
    }
    let tmp = to.with_extension("tmp");
    let mut unpack = || {
        let mut out = fs::File::create(&tmp)?;
        // The packs are hardly smaller compressed; the limit is only for safety.
        let mut gz = flate2::read::GzDecoder::new(fs::File::open(from)?).take(size * 4);
        loop {
            match gz.read(&mut buf)? {
                0 => break,
                n => out.write_all(&buf[..n])?,
            }
        }
        out.sync_all()?;
        fs::rename(&tmp, to)
    };
    if let Err(e) = unpack() {
        let _ = fs::remove_file(&tmp);
        return storage(e);
    }
    remove(from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn file(name: &'static str, body: &[u8]) -> File {
        let sha: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
        File { name, size: body.len() as u64, sha256: Box::leak(sha.into_boxed_str()) }
    }

    /// A server of one file, behind a redirect. Returns its address and the ranges it was asked for.
    async fn serve(body: Vec<u8>, ranges: bool, cut_first_at: Option<usize>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            let mut cut = cut_first_at;
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let Ok(b) = s.read_u8().await else { break };
                    head.push(b);
                }
                let head = String::from_utf8(head).unwrap().to_lowercase();
                if !head.starts_with("get /real/") {
                    let path = head.split(' ').nth(1).unwrap().to_string();
                    s.write_all(format!("HTTP/1.1 302 Found\r\nlocation: /real{path}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").as_bytes()).await.unwrap();
                    continue;
                }
                let range = head.lines().find_map(|l| l.strip_prefix("range: ")).unwrap_or("").to_string();
                log.lock().unwrap().push(range.clone());
                let from: usize = range.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap_or(0);
                let (status, body) = if ranges && from > 0 { ("206 Partial Content", &body[from..]) } else { ("200 OK", &body[..]) };
                s.write_all(format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
                s.write_all(&body[..cut.take().unwrap_or(body.len())]).await.unwrap();
            }
        });
        (base, asked)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap()
    }

    fn data() -> Vec<u8> {
        (0..200_000u32).flat_map(|n| (n.wrapping_mul(2654435761)).to_le_bytes()).collect()
    }

    #[tokio::test]
    async fn a_file_is_downloaded_checked_and_unpacked() {
        let dir = tempfile::tempdir().unwrap();
        let body = gz(&data());
        let f = file("a.tzf", &body);
        let (base, _) = serve(body.clone(), true, None).await;
        let seen = Mutex::new(Vec::new());
        fetch_all(&client(), &base, dir.path(), &[&f], |n, total| seen.lock().unwrap().push((n, total))).await.unwrap();
        assert_eq!(fs::read(dir.path().join("a.tzf")).unwrap(), data());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "nothing else is left");
        let seen = seen.into_inner().unwrap();
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0));
        assert_eq!(seen.last(), Some(&(f.size, f.size)));
    }

    #[tokio::test]
    async fn a_broken_download_goes_on_where_it_stopped() {
        for ranges in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let body = gz(&data());
            let f = file("a.tzf", &body);
            let (base, asked) = serve(body.clone(), ranges, Some(100_000)).await;
            let e = fetch_all(&client(), &base, dir.path(), &[&f], |_, _| {}).await.unwrap_err();
            assert!(e.starts_with("network: "), "{e}");
            assert!(!dir.path().join("a.tzf").exists());
            assert_eq!(fs::metadata(part(dir.path(), &f)).unwrap().len(), 100_000);
            fetch_all(&client(), &base, dir.path(), &[&f], |_, _| {}).await.unwrap();
            assert_eq!(fs::read(dir.path().join("a.tzf")).unwrap(), data());
            assert_eq!(*asked.lock().unwrap(), ["".to_string(), "bytes=100000-".into()]);
        }
    }

    #[tokio::test]
    async fn a_file_that_is_not_the_expected_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let body = gz(&data());
        let f = file("a.tzf", &body);
        let mut other = body.clone();
        other[50_000] ^= 1;
        let (base, _) = serve(other, true, None).await;
        let e = fetch_all(&client(), &base, dir.path(), &[&f], |_, _| {}).await.unwrap_err();
        assert!(e.starts_with("damaged: "), "{e}");
        let longer = [body, vec![0; 10]].concat();
        let (base, _) = serve(longer, true, None).await;
        let e = fetch_all(&client(), &base, dir.path(), &[&f], |_, _| {}).await.unwrap_err();
        assert!(e.starts_with("damaged: "), "{e}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0, "nothing of it is kept");
    }

    #[test]
    fn https_is_never_left() {
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(may_follow(&u("https://a/x"), &u("https://b/y")));
        assert!(!may_follow(&u("https://a/x"), &u("http://a/x")));
        assert!(!may_follow(&u("https://a/x"), &u("file:///x")));
    }

    #[test]
    fn the_table_is_complete() {
        for p in PACKS {
            assert!(p.file.sha256.len() == 64 && p.file.size > 20_000_000 && p.file.name.ends_with(".tzf") && !p.langs.is_empty(), "{}", p.file.name);
        }
        let names: std::collections::BTreeSet<_> = PACKS.iter().map(|p| p.file.name).collect();
        assert_eq!(names.len(), PACKS.len());
        // The app's languages; Swahili and Filipino have no pack.
        for code in "en ro it de es fr pt nl pl tr ru uk ar fa hi id vi zh ja ko bn bg fi zh-Hant ur ms cs hr sq uz el hu lv am th he ta sv da nb sk sr-Latn kk te".split(' ') {
            assert!(pack_of(Path::new("/nowhere"), code).is_some(), "{code}");
        }
        assert!(pack_of(Path::new("/nowhere"), "sw").is_none());
    }

    #[test]
    fn a_language_is_taken_from_a_pack_that_is_here() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(pack_of(d, "en").unwrap().0.file.name, "en-es-it-pt.tzf");
        assert!(paths(d, "en").err().unwrap().starts_with("no_pack: "));
        fs::write(d.join("en-ru-uk.tzf"), "x").unwrap();
        assert_eq!(pack_of(d, "en").unwrap().0.file.name, "en-ru-uk.tzf");
        assert!(paths(d, "en").is_err(), "the shared files are missing");
        for f in SHARED {
            fs::write(d.join(f.name), "x").unwrap();
        }
        assert_eq!(paths(d, "uk").unwrap().model_lang, "uk");
        let shown = catalog(d);
        let on: Vec<_> = shown["packs"].as_array().unwrap().iter().filter(|p| p["installed"] == true).collect();
        assert_eq!(on.len(), 1);
        // The last pack takes the shared files with it.
        delete(d, "en-ru-uk.tzf").unwrap();
        assert_eq!(fs::read_dir(d).unwrap().count(), 0);
        assert!(delete(d, "../en").unwrap_err().starts_with("not_found: "));
    }
}
