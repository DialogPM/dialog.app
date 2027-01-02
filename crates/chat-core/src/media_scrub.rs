//! Removes the metadata of outgoing videos and of HEIC / AVIF photos: where and when they were
//! made, with which device, by whom.
//!
//! Nothing is decoded or encoded again, and nothing moves: metadata is overwritten where it is
//! and its container element is renamed to the one that means "unused space" (`free` in ISO
//! files, Void in Matroska). The length of the file and every offset in it stay as they were, so
//! the picture and the sound are the same bytes as before.
//!
//! What is kept is named here, and what is not named goes: a box of a vendor we do not know is
//! metadata until proven otherwise.
//!
//! - ISO base media (MP4, MOV, M4V, 3GP): `udta`, `meta`, `uuid` and unknown boxes; the times in
//!   `mvhd`, `tkhd` and `mdhd`; the names of handlers and encoders; everything after the last
//!   box (some cameras append data there); and every track that is neither picture nor sound,
//!   samples included: cameras and drones record their position in such tracks (timed metadata,
//!   telemetry written as subtitles, time codes).
//! - HEIC, HEIF and AVIF: the `meta` box is the structure of the photo and stays. The Exif, XMP
//!   and other items that are not pictures are overwritten, descriptions and times among the
//!   properties go, and so does a video appended to the photo. The rotation is a property of its
//!   own (`irot`, `imir`), so the photo is still shown upright.
//! - Matroska and WebM: tags, attachments, the date, title, program names and identifiers of the
//!   file, track names, and unknown elements.
//!
//! Not looked into: the coded picture and sound themselves (an encoder may write its settings,
//! and a few camcorders the date, into the video stream), bytes of the media data that no track
//! refers to, colour profiles, and the subtitles and chapters of Matroska files.
//!
//! The file may come from anywhere, so it is treated as hostile: every read is checked against
//! its bounds, the work is linear in the size of the file, and what cannot be understood is
//! refused (`false`) instead of being passed on half cleaned.

use std::collections::BTreeMap;
use std::ops::Range;

/// Most boxes looked at in one container.
const MAX_BOXES: usize = 200_000;

type Kind = [u8; 4];

/// Cleans a video in place. False: not a format handled here, or damaged; the bytes may then be
/// partly overwritten and must not be sent.
#[must_use]
pub fn clean_video(data: &mut [u8]) -> bool {
    if data.starts_with(&EBML) {
        return matroska(data).is_some();
    }
    let known = matches!(data.get(4..8), Some(b"ftyp" | b"styp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip" | b"pnot"));
    known && iso(data, false).is_some()
}

/// Cleans a HEIC / HEIF / AVIF photo in place; as [`clean_video`].
#[must_use]
pub fn clean_heif(data: &mut [u8]) -> bool {
    data.get(4..8) == Some(b"ftyp") && iso(data, true).is_some()
}

/// How long a video lasts (ms) by its own header, not by what its sender says of it. None: no MP4
/// or MOV with a picture track, damaged, or one that does not say (a fragmented recording).
pub fn video_length_ms(data: &[u8]) -> Option<i64> {
    if !matches!(data.get(4..8), Some(b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip")) {
        return None;
    }
    let moov = inner(data, 0, data.len(), b"moov")?;
    let head = inner(data, moov.body, moov.end, b"mvhd")?;
    let (at, n) = match *data.get(head.body)? {
        0 => (head.body + 12, 4),
        1 => (head.body + 20, 8),
        _ => return None,
    };
    if at + 4 + n > head.end {
        return None;
    }
    let (per_second, length) = (be(data, at, 4)?, be(data, at + 4, n)?);
    // All ones: not known.
    if per_second == 0 || length == 0 || length == u64::MAX >> (64 - 8 * n) {
        return None;
    }
    let (mut from, mut picture) = (moov.body, false);
    while let Some(t) = inner(data, from, moov.end, b"trak") {
        let kind = inner(data, t.body, t.end, b"mdia").and_then(|m| inner(data, m.body, m.end, b"hdlr")).and_then(|h| kind_at(data, h.body + 8));
        picture |= kind == Some(*b"vide");
        from = t.end;
    }
    if !picture {
        return None;
    }
    i64::try_from(u128::from(length) * 1000 / u128::from(per_second)).ok()
}

// ---------------------------------------------------------------------------
// ISO base media
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Bx {
    kind: Kind,
    start: usize,
    body: usize,
    end: usize,
}

/// A big endian number of `n` (0 to 8) bytes.
fn be(data: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(data.get(at..at.checked_add(n)?)?.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b)))
}

fn be32(data: &[u8], at: usize) -> Option<usize> {
    be(data, at, 4).map(|v| v as usize)
}

fn kind_at(data: &[u8], at: usize) -> Option<Kind> {
    data.get(at..at.checked_add(4)?)?.try_into().ok()
}

fn zero(data: &mut [u8], r: Range<usize>) -> Option<()> {
    data.get_mut(r)?.fill(0);
    Some(())
}

/// The header of the box at `at`: its kind, where its body starts, its size (0: up to the end
/// of the file).
fn header(data: &[u8], at: usize, end: usize) -> Option<(Kind, usize, u64)> {
    if end.checked_sub(at)? < 8 {
        return None;
    }
    let (size, kind) = (be(data, at, 4)?, kind_at(data, at + 4)?);
    if size != 1 {
        return (size == 0 || size >= 8).then_some((kind, at + 8, size));
    }
    if end - at < 16 {
        return None;
    }
    let size = be(data, at + 8, 8)?;
    (size >= 16).then_some((kind, at + 16, size))
}

/// The boxes in `from..end`, the inside of a box. What does not fill a box at the end (some
/// writers end a list with four zero bytes) is zeroed.
fn children(data: &mut [u8], from: usize, end: usize) -> Option<Vec<Bx>> {
    if from > end || end > data.len() {
        return None;
    }
    let (mut at, mut out) = (from, Vec::new());
    while at < end {
        if end - at < 8 || data[at..end].iter().take(8).all(|b| *b == 0) {
            if end - at >= 8 && data[at..end].iter().any(|b| *b != 0) {
                return None;
            }
            zero(data, at..end)?;
            break;
        }
        let (kind, body, size) = header(data, at, end)?;
        if size == 0 || size > (end - at) as u64 || out.len() >= MAX_BOXES {
            return None;
        }
        let next = at + size as usize;
        out.push(Bx { kind, start: at, body, end: next });
        at = next;
    }
    Some(out)
}

/// The first box of this kind in `from..end`; nothing is changed.
fn inner(data: &[u8], from: usize, end: usize, kind: &Kind) -> Option<Bx> {
    let mut at = from;
    for _ in 0..MAX_BOXES {
        let (k, body, size) = header(data, at, end)?;
        let next = match size {
            0 => end,
            s if s <= (end - at) as u64 => at + s as usize,
            _ => return None,
        };
        if k == *kind {
            return Some(Bx { kind: k, start: at, body, end: next });
        }
        at = next;
    }
    None
}

/// Makes a box unused space.
fn void(data: &mut [u8], b: &Bx) -> Option<()> {
    data.get_mut(b.start + 4..b.start + 8)?.copy_from_slice(b"free");
    zero(data, b.body..b.end)
}

/// The children of a container after every one that is not in `keep` was made unused space.
fn keep_only(data: &mut [u8], from: usize, end: usize, keep: &[&Kind]) -> Option<Vec<Bx>> {
    let mut all = children(data, from, end)?;
    let mut failed = false;
    all.retain(|b| {
        let kept = keep.contains(&&b.kind);
        failed |= !kept && void(data, b).is_none();
        kept
    });
    (!failed).then_some(all)
}

fn find(list: &[Bx], kind: &Kind) -> Option<Bx> {
    list.iter().find(|b| b.kind == *kind).copied()
}

/// Makes everything from `at` one box of unused space.
fn void_tail(data: &mut [u8], at: usize) -> Option<()> {
    let len = data.len().checked_sub(at)?;
    zero(data, at..data.len())?;
    if len >= 8 {
        // Too long for 32 bits: 0, "up to the end of the file".
        let size = u32::try_from(len).unwrap_or(0);
        data[at..at + 4].copy_from_slice(&size.to_be_bytes());
        data[at + 4..at + 8].copy_from_slice(b"free");
    }
    Some(())
}

const TOP: &[&Kind] = &[b"ftyp", b"styp", b"moov", b"mdat", b"moof", b"mfra", b"sidx", b"ssix", b"pdin"];
const MOOV: &[&Kind] = &[b"mvhd", b"trak", b"mvex", b"iods"];
const TRAK: &[&Kind] = &[b"tkhd", b"edts", b"tref", b"mdia", b"tapt", b"load", b"trgr"];
const MDIA: &[&Kind] = &[b"mdhd", b"hdlr", b"minf", b"elng"];
const MINF: &[&Kind] = &[b"vmhd", b"smhd", b"nmhd", b"hdlr", b"dinf", b"stbl"];
const STBL: &[&Kind] = &[
    b"stsd", b"stts", b"ctts", b"cslg", b"stsc", b"stsz", b"stz2", b"stco", b"co64", b"stss", b"stps", b"stsh", b"padb", b"stdp", b"sdtp",
    b"sbgp", b"sgpd", b"subs", b"saiz", b"saio",
];
const MVEX: &[&Kind] = &[b"mehd", b"trex", b"leva", b"trep"];
const MOOF: &[&Kind] = &[b"mfhd", b"traf"];
const TRAF: &[&Kind] = &[b"tfhd", b"tfdt", b"trun", b"sbgp", b"sgpd", b"subs", b"saiz", b"saio", b"senc"];
const META: &[&Kind] = &[b"hdlr", b"pitm", b"iloc", b"iinf", b"iref", b"iprp", b"idat", b"dinf", b"grpl", b"ipro"];
/// Tracks that are kept: picture (and its transparency, and image sequences) and sound.
const TRACKS: &[&Kind] = &[b"vide", b"auxv", b"pict", b"soun"];
/// Items of a photo that are kept: coded pictures and how they are put together.
const PICTURES: &[&Kind] = &[b"hvc1", b"hev1", b"lhv1", b"vvc1", b"avc1", b"av01", b"grid", b"iovl", b"iden", b"tmap", b"unci"];

fn iso(data: &mut [u8], image: bool) -> Option<()> {
    let len = data.len();
    let (mut moovs, mut moofs, mut metas, mut mdats) = (vec![], vec![], vec![], Vec::<Range<usize>>::new());
    let (mut at, mut count) = (0, 0);
    while at < len {
        count += 1;
        if count > MAX_BOXES {
            return None;
        }
        // Whether the file is complete up to here: what follows and makes no sense was appended.
        let complete = !mdats.is_empty() && !(if image { &metas } else { &moovs }).is_empty();
        let known = |k: &Kind| TOP.contains(&k) || (image && k == b"meta");
        let (kind, body, size) = match header(data, at, len) {
            Some(h) if h.0 != [0; 4] => h,
            _ if complete => {
                void_tail(data, at)?;
                break;
            }
            _ => return None,
        };
        // A second file after a photo: the short video some phones take with it.
        if image && kind == *b"ftyp" && at > 0 {
            if !complete {
                return None;
            }
            void_tail(data, at)?;
            break;
        }
        let end = match size {
            0 => len,
            s if s <= (len - at) as u64 => at + s as usize,
            // Cut short while it was written or copied: what is there can be played.
            _ if kind == *b"mdat" => len,
            _ if complete && !known(&kind) => {
                void_tail(data, at)?;
                break;
            }
            _ => return None,
        };
        let b = Bx { kind, start: at, body, end };
        match &kind {
            b"moov" => moovs.push(b),
            b"moof" => moofs.push(b),
            b"mdat" => mdats.push(body..end),
            b"meta" if image => metas.push(b),
            k if known(k) => {}
            _ => void(data, &b)?,
        }
        at = end;
    }

    let (mut kept, mut dropped) = (0, Vec::new());
    for m in &moovs {
        kept += moov(data, m, &mdats, &mut dropped)?;
    }
    dropped.sort_unstable();
    for m in &moofs {
        for t in keep_only(data, m.body, m.end, MOOF)?.iter().filter(|b| b.kind == *b"traf") {
            let parts = keep_only(data, t.body, t.end, TRAF)?;
            let id = be32(data, find(&parts, b"tfhd")?.body + 4)?;
            // Pieces of a track that was removed: where their data is, is not looked up here.
            if dropped.binary_search(&id).is_ok() {
                return None;
            }
        }
    }
    if !image {
        return (kept > 0).then_some(());
    }
    if metas.is_empty() {
        return None;
    }
    for m in &metas {
        photo_items(data, m, &mdats)?;
    }
    Some(())
}

/// The creation and modification times of a `mvhd`, `tkhd` or `mdhd`.
fn zero_times(data: &mut [u8], b: &Bx) -> Option<()> {
    let n = match *data.get(b.body)? {
        0 => 8,
        1 => 16,
        _ => return None,
    };
    let r = b.body + 4..b.body + 4 + n;
    (r.end <= b.end).then_some(())?;
    zero(data, r)
}

/// The kind a `hdlr` declares; its name (often the maker of the camera) is emptied.
fn handler(data: &mut [u8], b: &Bx) -> Option<Kind> {
    if b.end - b.body < 12 {
        return None;
    }
    zero(data, b.body + 12..b.end)?;
    kind_at(data, b.body + 8)
}

struct Track {
    bx: Bx,
    parts: Vec<Bx>,
    mdia: Vec<Bx>,
    id: usize,
    handler: Kind,
}

/// Cleans a `moov`; returns how many tracks stay, and adds the ids of the others to `dropped`.
fn moov(data: &mut [u8], m: &Bx, mdats: &[Range<usize>], dropped: &mut Vec<usize>) -> Option<usize> {
    let all = children(data, m.body, m.end)?;
    // A compressed header, or one that only refers to other files.
    if find(&all, b"cmov").is_some() || find(&all, b"rmra").is_some() {
        return None;
    }
    let mut tracks = Vec::new();
    for b in keep_only(data, m.body, m.end, MOOV)? {
        match &b.kind {
            b"mvhd" => zero_times(data, &b)?,
            b"mvex" => {
                keep_only(data, b.body, b.end, MVEX)?;
            }
            b"trak" => {
                let parts = children(data, b.body, b.end)?;
                let tkhd = find(&parts, b"tkhd")?;
                let id_at = tkhd.body + if *data.get(tkhd.body)? == 0 { 12 } else { 20 };
                if id_at + 4 > tkhd.end {
                    return None;
                }
                let id = be32(data, id_at)?;
                let mdia = find(&parts, b"mdia")?;
                let mdia = children(data, mdia.body, mdia.end)?;
                let handler = handler(data, &find(&mdia, b"hdlr")?)?;
                tracks.push(Track { bx: b, parts, mdia, id, handler });
            }
            _ => {}
        }
    }
    let (keep, drop): (Vec<_>, Vec<_>) = tracks.into_iter().partition(|t| TRACKS.contains(&&t.handler));
    let mut budget = data.len();
    for t in &drop {
        for r in samples(data, t, mdats)? {
            // Samples that overlap many times over: not a real file.
            budget = budget.checked_sub(r.len())?;
            zero(data, r)?;
        }
        dropped.push(t.id);
    }
    for t in &drop {
        void(data, &t.bx)?;
    }
    let mut ids: Vec<usize> = keep.iter().map(|t| t.id).collect();
    ids.sort_unstable();
    for t in &keep {
        track(data, t, &ids)?;
    }
    Some(keep.len())
}

/// Cleans a track that stays. `ids`: the tracks of the file that stay.
fn track(data: &mut [u8], t: &Track, ids: &[usize]) -> Option<()> {
    for b in keep_only(data, t.bx.body, t.bx.end, TRAK)? {
        match &b.kind {
            b"tkhd" => zero_times(data, &b)?,
            b"mdia" => {
                keep_only(data, b.body, b.end, MDIA)?;
            }
            // References to tracks that are gone.
            b"tref" => {
                for r in children(data, b.body, b.end)? {
                    let gone = data[r.body..r.end].chunks_exact(4).any(|id| ids.binary_search(&(u32::from_be_bytes([id[0], id[1], id[2], id[3]]) as usize)).is_err());
                    if gone {
                        void(data, &r)?;
                    }
                }
            }
            _ => {}
        }
    }
    for b in &t.mdia {
        match &b.kind {
            b"mdhd" => zero_times(data, b)?,
            b"hdlr" => {
                handler(data, b)?;
            }
            b"minf" => {
                for c in keep_only(data, b.body, b.end, MINF)? {
                    match &c.kind {
                        b"hdlr" => {
                            handler(data, &c)?;
                        }
                        b"dinf" => data_references(data, &c)?,
                        b"stbl" => {
                            for s in keep_only(data, c.body, c.end, STBL)?.iter().filter(|s| s.kind == *b"stsd") {
                                sample_descriptions(data, s, t.handler == *b"soun")?;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Some(())
}

/// Where the media is: always this file. An address or a path of another one goes.
fn data_references(data: &mut [u8], dinf: &Bx) -> Option<()> {
    for d in keep_only(data, dinf.body, dinf.end, &[b"dref"])? {
        for r in children(data, d.body.checked_add(8)?, d.end)? {
            if r.end - r.body > 4 {
                zero(data, r.body + 4..r.end)?;
            }
        }
    }
    Some(())
}

/// The names of the encoder's maker and of the encoder.
fn sample_descriptions(data: &mut [u8], stsd: &Bx, sound: bool) -> Option<()> {
    for e in children(data, stsd.body.checked_add(8)?, stsd.end)? {
        let (vendor, name) = (e.body + 12..e.body + 16, e.body + 42..e.body + 74);
        if vendor.end <= e.end {
            zero(data, vendor)?;
        }
        if !sound && name.end <= e.end {
            zero(data, name)?;
        }
    }
    Some(())
}

/// Where the samples of a track are, all of it inside the media data.
fn samples(data: &mut [u8], t: &Track, mdats: &[Range<usize>]) -> Option<Vec<Range<usize>>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    find(&t.parts, b"mdia")?;
    let Some(minf) = find(&t.mdia, b"minf") else { return Some(out) };
    let minf = children(data, minf.body, minf.end)?;
    let Some(stbl) = find(&minf, b"stbl") else { return Some(out) };
    let stbl = children(data, stbl.body, stbl.end)?;
    let (chunks, wide) = match (find(&stbl, b"stco"), find(&stbl, b"co64")) {
        (Some(b), _) => (b, 4),
        (None, Some(b)) => (b, 8),
        (None, None) => return Some(out),
    };
    // A table says how many entries it has: never more than fit in it.
    let count = |data: &[u8], at: usize, from: usize, end: usize, bits: usize| -> Option<usize> {
        let n = be32(data, at)?;
        (n as u64 * bits as u64 <= end.checked_sub(from)? as u64 * 8).then_some(n)
    };
    let n_chunks = count(data, chunks.body + 4, chunks.body + 8, chunks.end, wide * 8)?;
    if n_chunks == 0 {
        return Some(out);
    }
    let stsc = find(&stbl, b"stsc")?;
    let n_runs = count(data, stsc.body + 4, stsc.body + 8, stsc.end, 96)?;
    // The size of every sample, or the bits each entry of the table has.
    let (table, fixed, bits, mut left) = match (find(&stbl, b"stsz"), find(&stbl, b"stz2")) {
        (Some(b), _) => match be32(data, b.body + 4)? {
            0 => (b.body + 12, None, 32, count(data, b.body + 8, b.body + 12, b.end, 32)?),
            size => (0, Some(size), 0, be32(data, b.body + 8)?),
        },
        (None, Some(b)) => {
            let bits = *data.get(b.body + 7)? as usize;
            matches!(bits, 4 | 8 | 16).then_some(())?;
            (b.body + 12, None, bits, count(data, b.body + 8, b.body + 12, b.end, bits)?)
        }
        (None, None) => return None,
    };
    let (mut run, mut per_chunk, mut sample) = (0, 0, 0usize);
    for c in 0..n_chunks {
        while run < n_runs && be32(data, stsc.body + 8 + run * 12)? <= c + 1 {
            per_chunk = be32(data, stsc.body + 12 + run * 12)?;
            run += 1;
        }
        let here = per_chunk.min(left);
        left -= here;
        let size = match fixed {
            Some(size) => (size as u64).checked_mul(here as u64)?,
            None => {
                let mut sum = 0u64;
                for i in sample..sample + here {
                    sum += match bits {
                        4 => u64::from((data.get(table + i / 2)? >> (4 * (1 - i % 2))) & 0x0F),
                        _ => be(data, table + i * bits / 8, bits / 8)?,
                    };
                }
                sum
            }
        };
        sample = sample.checked_add(here)?;
        if size == 0 {
            continue;
        }
        let from = be(data, chunks.body + 8 + c * wide, wide)?;
        out.push(inside(mdats, from, size)?);
    }
    Some(out)
}

/// `from..from + size` when it is inside one of `areas` (in order, not overlapping).
fn inside(areas: &[Range<usize>], from: u64, size: u64) -> Option<Range<usize>> {
    let end = usize::try_from(from.checked_add(size)?).ok()?;
    let from = usize::try_from(from).ok()?;
    let a = areas.get(areas.partition_point(|a| a.start <= from).checked_sub(1)?)?;
    (end <= a.end).then_some(from..end)
}

/// Cleans the `meta` of a photo and the items of it that are not pictures.
fn photo_items(data: &mut [u8], meta: &Bx, mdats: &[Range<usize>]) -> Option<()> {
    let parts = keep_only(data, meta.body.checked_add(4)?, meta.end, META)?;
    let idat = find(&parts, b"idat").map(|b| b.body..b.end);
    // The items to overwrite, by id: with what.
    let mut wipe: BTreeMap<u64, &'static [u8]> = BTreeMap::new();
    let mut primary = None;
    for b in &parts {
        match &b.kind {
            b"hdlr" => {
                handler(data, b)?;
            }
            b"pitm" => primary = Some(be(data, b.body + 4, if *data.get(b.body)? == 0 { 2 } else { 4 })?),
            b"iinf" => {
                let from = b.body + if *data.get(b.body)? == 0 { 6 } else { 8 };
                for e in children(data, from, b.end)? {
                    if e.kind == *b"free" {
                        void(data, &e)?;
                    } else {
                        item_entry(data, &e, &mut wipe)?;
                    }
                }
            }
            b"iprp" => {
                for c in children(data, b.body, b.end)?.iter().filter(|c| c.kind == *b"ipco") {
                    for p in children(data, c.body, c.end)? {
                        // Descriptions and times. The box stays (as unused space): properties are
                        // referred to by their place in the list.
                        if matches!(&p.kind, b"udes" | b"crtt" | b"mdft" | b"altt" | b"uuid" | b"free" | b"skip") {
                            void(data, &p)?;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if wipe.contains_key(&primary?) {
        return None;
    }
    let mut budget = data.len();
    for b in parts.iter().filter(|b| b.kind == *b"iloc") {
        wipe_items(data, b, &wipe, mdats, idat.clone(), &mut budget)?;
    }
    Some(())
}

/// Orders an empty TIFF directory: an Exif item with nothing in it.
const EMPTY_EXIF: &[u8] = b"\0\0\0\0MM\0\x2a\0\0\0\x08\0\0\0\0\0\0";
const EMPTY_XMP: &[u8] = b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>";

/// An `infe`: an item that is not a picture is noted in `wipe`.
fn item_entry(data: &mut [u8], e: &Bx, wipe: &mut BTreeMap<u64, &'static [u8]>) -> Option<()> {
    if e.kind != *b"infe" {
        return None;
    }
    let version = *data.get(e.body)?;
    let wide = if version == 3 { 4 } else { 2 };
    let id = be(data, e.body + 4, wide)?;
    let after = e.body + 4 + wide + 2;
    if version < 2 {
        // Items of the first version have no kind: never a picture.
        wipe.insert(id, b"");
        return (after <= e.end).then_some(());
    }
    if version > 3 || after + 4 > e.end {
        return None;
    }
    let kind = kind_at(data, after)?;
    if kind == *b"mime" {
        // The name, then the type of the content.
        let text = data.get(after + 4..e.end)?;
        let name = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        let xmp = text[name..].starts_with(b"\0application/rdf+xml");
        data[after + 4..after + 4 + name].fill(b' ');
        wipe.insert(id, if xmp { EMPTY_XMP } else { b"" });
        return Some(());
    }
    if kind != *b"uri " {
        zero(data, after + 4..e.end)?;
    }
    if !PICTURES.contains(&&kind) {
        wipe.insert(id, if kind == *b"Exif" { EMPTY_EXIF } else { b"" });
    }
    Some(())
}

/// Overwrites the content of the items in `wipe`, found through an `iloc`.
fn wipe_items(
    data: &mut [u8],
    b: &Bx,
    wipe: &BTreeMap<u64, &'static [u8]>,
    mdats: &[Range<usize>],
    idat: Option<Range<usize>>,
    budget: &mut usize,
) -> Option<()> {
    let idat: Vec<Range<usize>> = idat.into_iter().collect();
    let version = *data.get(b.body)?;
    if version > 2 {
        return None;
    }
    let sizes = be(data, b.body + 4, 2)? as usize;
    let nibble = |shift: usize| Some((sizes >> shift) & 0x0F).filter(|n| matches!(n, 0 | 4 | 8));
    let (offset, length, base) = (nibble(12)?, nibble(8)?, nibble(4)?);
    let index = if version == 0 { 0 } else { nibble(0)? };
    let mut at = b.body + 6;
    // Reads the next `n` bytes, never past the box.
    let next = |data: &[u8], at: &mut usize, n: usize| -> Option<u64> {
        let v = be(data, *at, n)?;
        *at += n;
        (*at <= b.end).then_some(v)
    };
    let wide = if version == 2 { 4 } else { 2 };
    let items = next(data, &mut at, wide)?;
    for _ in 0..items {
        let id = next(data, &mut at, wide)?;
        let method = if version == 0 { 0 } else { next(data, &mut at, 2)? & 0x0F };
        let elsewhere = next(data, &mut at, 2)?;
        let base = next(data, &mut at, base)?;
        let extents = next(data, &mut at, 2)?;
        let Some(fill) = wipe.get(&id) else {
            at = at.checked_add(extents as usize * (index + offset + length))?;
            (at <= b.end).then_some(())?;
            continue;
        };
        let mut fill = *fill;
        let mut ranges = Vec::new();
        for _ in 0..extents {
            next(data, &mut at, index)?;
            let from = base.checked_add(next(data, &mut at, offset)?)?;
            let size = next(data, &mut at, length)?;
            // In another file, "all of it", or part of another item: nothing a camera writes.
            if elsewhere != 0 || size == 0 {
                return None;
            }
            ranges.push(match method {
                0 => inside(mdats, from, size).or_else(|| inside(&idat, from, size))?,
                1 => inside(&idat, from.checked_add(idat.first()?.start as u64)?, size)?,
                _ => return None,
            });
        }
        let total: usize = ranges.iter().map(|r| r.len()).sum();
        *budget = budget.checked_sub(total)?;
        if fill.len() > total {
            fill = b"";
        }
        let pad = if fill == EMPTY_XMP { b' ' } else { 0 };
        for r in ranges {
            for byte in data.get_mut(r)? {
                *byte = fill.first().copied().unwrap_or(pad);
                fill = fill.get(1..).unwrap_or(b"");
            }
        }
    }
    Some(())
}

// ---------------------------------------------------------------------------
// Matroska and WebM
// ---------------------------------------------------------------------------

const EBML: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
const EBML_ID: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const INFO: u32 = 0x1549_A966;
const TRACK_LIST: u32 = 0x1654_AE6B;
const CLUSTER: u32 = 0x1F43_B675;
const CUES: u32 = 0x1C53_BB6B;
const CHAPTERS: u32 = 0x1043_A770;
const TAGS: u32 = 0x1254_C367;
const ATTACHMENTS: u32 = 0x1941_A469;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_TYPE: u32 = 0x83;
const TYPE_METADATA: u64 = 0x21;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
/// The programs that wrote the file: must be there, may be empty.
const MUXING_APP: u32 = 0x4D80;
const WRITING_APP: u32 = 0x5741;
/// Of a track: its name, the codec's name, settings and addresses, a link to an attachment, and
/// the checksum (wrong once any of them is gone).
const TRACK_METADATA: &[u32] = &[0x536E, 0x25_8688, 0x3A_9697, 0x3B_4040, 0x26_B240, 0x7446, 0xBF, VOID];
const VOID: u32 = 0xEC;

struct El {
    id: u32,
    start: usize,
    body: usize,
    /// None: unknown, it ends where something that cannot be in it starts.
    size: Option<u64>,
}

fn element(data: &[u8], at: usize, end: usize) -> Option<El> {
    let first = *data.get(at)?;
    let id_len = first.leading_zeros() as usize + 1;
    if id_len > 4 {
        return None;
    }
    let id = be(data, at, id_len)? as u32;
    let size_at = at + id_len;
    let size_len = data.get(size_at)?.leading_zeros() as usize + 1;
    if size_len > 8 {
        return None;
    }
    let mask = (1u64 << (7 * size_len)) - 1;
    let size = be(data, size_at, size_len)? & mask;
    let body = size_at + size_len;
    (body <= end).then_some(El { id, start: at, body, size: (size != mask).then_some(size) })
}

/// Where an element ends, when it has a size and is whole.
fn whole(e: &El, end: usize) -> Option<usize> {
    e.size.filter(|s| *s <= (end - e.body) as u64).map(|s| e.body + s as usize)
}

/// Makes `from..end` one Void element.
fn void_element(data: &mut [u8], from: usize, end: usize) -> Option<()> {
    let len = end.checked_sub(from)?;
    zero(data, from..end)?;
    if len >= 9 {
        data[from + 1..from + 9].copy_from_slice(&((1u64 << 56) | (len - 9) as u64).to_be_bytes());
    } else if len >= 2 {
        data[from + 1] = 0x80 | (len - 2) as u8;
    }
    if len >= 2 {
        data[from] = VOID as u8;
    }
    Some(())
}

fn matroska(data: &mut [u8]) -> Option<()> {
    let len = data.len();
    let head = element(data, 0, len)?;
    let mut at = whole(&head, len)?;
    let mut segments = 0;
    while at < len {
        match element(data, at, len) {
            Some(e) if e.id == SEGMENT => {
                let end = whole(&e, len).unwrap_or(len);
                at = segment(data, e.body, end, e.size.is_none())?;
                segments += 1;
            }
            // Another file joined to this one.
            Some(e) if e.id == EBML_ID && segments > 0 => at = whole(&e, len)?,
            Some(e) if whole(&e, len).is_some() => {
                let end = whole(&e, len)?;
                void_element(data, at, end)?;
                at = end;
            }
            _ if segments > 0 => {
                void_element(data, at, len)?;
                break;
            }
            _ => return None,
        }
    }
    (segments > 0).then_some(())
}

fn in_segment(id: u32) -> bool {
    matches!(id, SEEK_HEAD | INFO | TRACK_LIST | CLUSTER | CUES | CHAPTERS | TAGS | ATTACHMENTS)
}

/// Cleans a segment; returns where it ends.
fn segment(data: &mut [u8], from: usize, end: usize, open: bool) -> Option<usize> {
    let (mut at, mut tracks, mut clusters) = (from, false, false);
    while at < end {
        let e = match element(data, at, end) {
            Some(e) => e,
            // The end of a recording that was cut short.
            None if clusters => {
                void_element(data, at, end)?;
                break;
            }
            None => return None,
        };
        if open && matches!(e.id, SEGMENT | EBML_ID) {
            return tracks.then_some(at);
        }
        let stop = whole(&e, end);
        at = match e.id {
            CLUSTER => {
                clusters = true;
                match (stop, e.size) {
                    (Some(stop), _) => stop,
                    (None, Some(_)) => end,
                    (None, None) => open_cluster(data, e.body, end)?,
                }
            }
            INFO | TRACK_LIST => {
                let stop = stop?;
                tracks |= e.id == TRACK_LIST;
                if e.id == INFO {
                    file_info(data, e.body, stop)?;
                } else {
                    track_list(data, e.body, stop)?;
                }
                stop
            }
            SEEK_HEAD | CUES | CHAPTERS if stop.is_some() => stop?,
            _ => match stop {
                Some(stop) => {
                    void_element(data, e.start, stop)?;
                    stop
                }
                None if clusters => {
                    void_element(data, e.start, end)?;
                    end
                }
                None => return None,
            },
        };
    }
    tracks.then_some(end)
}

/// Finds the end of a cluster that does not say its size (a recording made live).
fn open_cluster(data: &mut [u8], from: usize, end: usize) -> Option<usize> {
    let mut at = from;
    while at < end {
        let Some(e) = element(data, at, end) else {
            void_element(data, at, end)?;
            return Some(end);
        };
        if in_segment(e.id) || matches!(e.id, SEGMENT | EBML_ID) {
            return Some(at);
        }
        e.size?;
        let stop = whole(&e, end).unwrap_or(end);
        if e.id == VOID {
            void_element(data, at, stop)?;
        }
        at = stop;
    }
    Some(end)
}

fn file_info(data: &mut [u8], from: usize, end: usize) -> Option<()> {
    let mut at = from;
    while at < end {
        let e = element(data, at, end)?;
        let stop = whole(&e, end)?;
        match e.id {
            TIMESTAMP_SCALE | DURATION => {}
            MUXING_APP | WRITING_APP => zero(data, e.body..stop)?,
            _ => void_element(data, at, stop)?,
        }
        at = stop;
    }
    Some(())
}

fn track_list(data: &mut [u8], from: usize, end: usize) -> Option<()> {
    let mut at = from;
    while at < end {
        let e = element(data, at, end)?;
        let stop = whole(&e, end)?;
        if e.id == TRACK_ENTRY {
            let mut at = e.body;
            while at < stop {
                let c = element(data, at, stop)?;
                let c_stop = whole(&c, stop)?;
                if TRACK_METADATA.contains(&c.id) {
                    void_element(data, at, c_stop)?;
                } else if c.id == TRACK_TYPE && be(data, c.body, (c_stop - c.body).min(8))? == TYPE_METADATA {
                    // Its blocks are all over the file: not removed here, so not sent.
                    return None;
                }
                at = c_stop;
            }
        } else {
            void_element(data, at, stop)?;
        }
        at = stop;
    }
    Some(())
}

#[cfg(test)]
pub(crate) mod tests {
    use rand::{Rng, SeedableRng};

    use super::*;

    const SECRET: &[u8] = b"+44.4268+026.1025/SECRET";
    const TIME: [u8; 4] = [0xE1, 0xE2, 0xE3, 0xE4];

    fn bx(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat()
    }

    /// The same with a 64 bit size.
    fn big(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        [&1u32.to_be_bytes()[..], kind, &(body.len() as u64 + 16).to_be_bytes(), &body].concat()
    }

    fn n(v: usize) -> [u8; 4] {
        (v as u32).to_be_bytes()
    }

    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// Where `needle` is, once.
    fn position(hay: &[u8], needle: &[u8]) -> usize {
        assert_eq!(hay.windows(needle.len()).filter(|w| *w == needle).count(), 1);
        hay.windows(needle.len()).position(|w| w == needle).unwrap()
    }

    fn hdlr(kind: &[u8; 4], name: &[u8]) -> Vec<u8> {
        bx(b"hdlr", &[&n(0), b"mhlr", kind, &[7; 12], name, b"\0"])
    }

    /// A track with one chunk of two samples, `size` bytes each, at `offset`.
    fn trak(id: usize, kind: &[u8; 4], offset: usize, size: usize, wide: bool, extra: &[&[u8]]) -> Vec<u8> {
        let tkhd = bx(b"tkhd", &[&n(7), &TIME, &TIME, &n(id), &[0; 60]]);
        let entry = bx(b"avc1", &[&[0; 6], &[0, 1], &[0; 4], b"VEND", &[1; 26], b"\x0dCamera Model!", &[0; 18], &[0, 24, 255, 255], &bx(b"avcC", &[b"codec setup"])]);
        let chunks = if wide { bx(b"co64", &[&n(0), &n(1), &(offset as u64).to_be_bytes()]) } else { bx(b"stco", &[&n(0), &n(1), &n(offset)]) };
        let stbl = bx(
            b"stbl",
            &[
                &bx(b"stsd", &[&n(0), &n(1), &entry]),
                &bx(b"stts", &[&n(0), &n(1), &n(2), &n(512)]),
                &bx(b"stsc", &[&n(0), &n(1), &n(1), &n(2), &n(1)]),
                &bx(b"stsz", &[&n(0), &n(0), &n(2), &n(size), &n(size)]),
                &chunks,
            ],
        );
        let minf = bx(b"minf", &[&bx(b"vmhd", &[&[0; 12]]), &bx(b"dinf", &[&bx(b"dref", &[&n(0), &n(1), &bx(b"url ", &[&n(1)])])]), &stbl]);
        let mdia = bx(b"mdia", &[&bx(b"mdhd", &[&n(0), &TIME, &TIME, &n(1000), &n(2000), &n(0)]), &hdlr(kind, b"Camera Maker"), &minf]);
        bx(b"trak", &[&tkhd, &mdia, &extra.concat()])
    }

    const PICTURE: &[u8] = b"PICTURE-SAMPLE-1PICTURE-SAMPLE-2";

    /// ftyp, mdat (the picture, then `more`), moov with `extra` beside the picture's track.
    fn movie(wide: bool, more: &[u8], extra: impl Fn(usize) -> Vec<Vec<u8>>) -> Vec<u8> {
        let ftyp = bx(b"ftyp", &[b"isom", &n(0), b"isommp42"]);
        let mdat = if wide { big(b"mdat", &[PICTURE, more]) } else { bx(b"mdat", &[PICTURE, more]) };
        let at = ftyp.len() + if wide { 16 } else { 8 };
        let mvhd = bx(b"mvhd", &[&n(0), &TIME, &TIME, &n(1000), &n(2000), &[0; 80]]);
        let video = trak(1, b"vide", at, 16, wide, &[&bx(b"udta", &[&bx(b"name", &[SECRET])]), &bx(b"tref", &[&bx(b"cdsc", &[&n(2)])])]);
        let mut moov = vec![mvhd, video];
        moov.extend(extra(at + PICTURE.len()));
        let parts: Vec<&[u8]> = moov.iter().map(|b| &b[..]).collect();
        let moov = if wide { big(b"moov", &parts) } else { bx(b"moov", &parts) };
        [ftyp, mdat, moov].concat()
    }

    /// A small video that says where it was made (`SECRET`), for the tests of what is sent.
    pub fn video_with_place() -> Vec<u8> {
        movie(false, b"", |_| vec![bx(b"udta", &[&bx(b"\xA9xyz", &[SECRET])])])
    }

    /// The same video, which says that it lasts this long.
    pub fn video_lasting(ms: u32) -> Vec<u8> {
        let mut v = video_with_place();
        let at = position(&v, b"mvhd") + 4 + 16;
        v[at..at + 4].copy_from_slice(&ms.to_be_bytes());
        v
    }

    /// The same for a HEIC photo.
    pub fn heic_with_place() -> Vec<u8> {
        photo(&[(1, b"hvc1\0", b"CODED-PICTURE"), (2, b"Exif\0", SECRET)], b"")
    }

    fn cleaned(src: &[u8]) -> Vec<u8> {
        let mut out = src.to_vec();
        assert!(clean_video(&mut out));
        assert_eq!(out.len(), src.len());
        let mut again = out.clone();
        assert!(clean_video(&mut again));
        assert_eq!(again, out, "a cleaned file stays as it is");
        out
    }

    /// Outside the bytes of `gone` nothing may have changed.
    fn only_changed(src: &[u8], out: &[u8], gone: &[&[u8]]) {
        let mut allowed = vec![false; src.len()];
        for g in gone {
            for i in 0..=src.len() - g.len() {
                if &src[i..i + g.len()] == *g {
                    allowed[i..i + g.len()].fill(true);
                }
            }
        }
        for i in 0..src.len() {
            assert!(src[i] == out[i] || allowed[i], "byte {i} changed: {} -> {}", src[i], out[i]);
        }
    }

    #[test]
    fn the_length_of_a_video_is_read_from_its_header() {
        assert_eq!(video_length_ms(&video_with_place()), Some(2000));
        assert_eq!(video_length_ms(&cleaned(&video_lasting(29_970))), Some(29_970), "cleaning keeps it");
        assert_eq!(video_length_ms(&movie(true, b"", |_| vec![])), Some(2000), "64 bit sizes");
        // The header with 64 bit times.
        let long = bx(b"mvhd", &[&[1, 0, 0, 0], &[9; 16], &n(600), &(600u64 * 45).to_be_bytes(), &[0; 80]]);
        let file = |parts: &[&[u8]]| [bx(b"ftyp", &[b"isom", &n(0)]), bx(b"moov", parts)].concat();
        let picture = trak(1, b"vide", 0, 1, false, &[]);
        assert_eq!(video_length_ms(&file(&[&long, &picture])), Some(45_000));
        // Sound only, no length, a unit of nothing, and what is no MP4.
        let head = |unit: usize, length: u32| bx(b"mvhd", &[&n(0), &TIME, &TIME, &n(unit), &length.to_be_bytes(), &[0; 80]]);
        assert_eq!(video_length_ms(&file(&[&head(1000, 2000), &trak(1, b"soun", 0, 1, false, &[])])), None);
        for (unit, length) in [(1000, 0), (0, 5), (1000, u32::MAX)] {
            assert_eq!(video_length_ms(&file(&[&head(unit, length), &picture])), None);
        }
        for bad in [&b""[..], b"hello, this is text", &webm(false), &heic_with_place()] {
            assert_eq!(video_length_ms(bad), None);
        }
        // Cut anywhere: an answer or none, never a panic.
        let whole = video_with_place();
        (0..whole.len()).for_each(|k| assert!(video_length_ms(&whole[..k]).is_none_or(|d| d == 2000)));
    }

    #[test]
    fn mp4_location_and_times_go_and_nothing_moves() {
        for wide in [false, true] {
            let udta = bx(b"udta", &[&bx(b"\xA9xyz", &[&[0, 24, 0x15, 0xC7], SECRET])]);
            let uuid = bx(b"uuid", &[&[0xBE; 16], b"<x:xmpmeta>SECRET</x:xmpmeta>"]);
            let src = movie(wide, b"", |_| vec![udta.clone(), uuid.clone()]);
            let out = cleaned(&src);
            for gone in [SECRET, b"SECRET", &TIME, b"Camera", b"VEND", b"udta", b"uuid"] {
                assert!(has(&src, gone) && !has(&out, gone), "{:?}", String::from_utf8_lossy(gone));
            }
            let name = bx(b"udta", &[&bx(b"name", &[SECRET])]);
            let handler = hdlr(b"vide", b"Camera Maker");
            only_changed(&src, &out, &[&udta, &uuid, &name, &TIME, &handler[20..], b"VEND", b"\x0dCamera Model!", &bx(b"cdsc", &[&n(2)])]);
            // The sample is where the table says, in both files.
            let table = if wide { position(&out, b"co64") + 16 } else { position(&out, b"stco") + 12 };
            let at = be32(&out, table).unwrap();
            assert_eq!(&out[at..at + 32], PICTURE);
        }
    }

    #[test]
    fn mov_keys_and_position_tracks_go() {
        let keys = bx(b"keys", &[&n(0), &n(1), &bx(b"mdta", &[b"com.apple.quicktime.location.ISO6709"])]);
        let ilst = bx(b"ilst", &[&bx(&n(1), &[&bx(b"data", &[&n(1), &n(0), SECRET])])]);
        let meta = bx(b"meta", &[&hdlr(b"mdta", b""), &keys, &ilst]);
        // A telemetry track: its two samples follow the picture in the media data.
        let mut src = movie(false, b"GPS-SAMPLE-1GPS-SAMPLE-2", |at| vec![trak(2, b"meta", at, 12, false, &[]), meta.clone()]);
        src.extend(bx(b"meta", &[SECRET]));
        src.extend(b"\0\0\x10SEFDappended by the camera SECRET");
        let out = cleaned(&src);
        for gone in [SECRET, b"SECRET", b"GPS-SAMPLE", b"ISO6709", b"meta", b"appended"] {
            assert!(has(&src, gone) && !has(&out, gone), "{:?}", String::from_utf8_lossy(gone));
        }
        assert_eq!(position(&out, PICTURE), position(&src, PICTURE));
        assert!(!has(&out, b"cdsc"), "no reference to the track that is gone");

        // Samples said to be outside the media data: refused, not overwritten elsewhere.
        let mut bad = movie(false, b"", |_| vec![trak(2, b"meta", 0, 12, false, &[])]);
        assert!(!clean_video(&mut bad));
        // Without a picture or sound there is nothing to send.
        let mut bad = [bx(b"ftyp", &[b"qt  "]), bx(b"moov", &[&meta])].concat();
        assert!(!clean_video(&mut bad));
    }

    #[test]
    fn fragmented_recordings() {
        let traf = |id: usize| bx(b"traf", &[&bx(b"tfhd", &[&n(0), &n(id)]), &bx(b"uuid", &[&[1; 16], SECRET])]);
        let file = |id: usize| {
            let mut f = movie(false, b"", |at| vec![trak(2, b"text", at, 0, false, &[]), bx(b"mvex", &[&bx(b"trex", &[&[0; 24]])])]);
            f.extend(bx(b"moof", &[&bx(b"mfhd", &[&n(0), &n(1)]), &traf(id)]));
            f.extend(bx(b"mdat", &[b"fragment"]));
            f
        };
        let out = cleaned(&file(1));
        assert!(!has(&out, SECRET) && has(&out, b"fragment"));
        assert!(!clean_video(&mut file(2)), "pieces of a removed track");
    }

    /// A photo: `items` are (id, kind and the rest of its entry, data), the data in the mdat.
    fn photo(items: &[(u16, &[u8], &[u8])], tail: &[u8]) -> Vec<u8> {
        let ftyp = bx(b"ftyp", &[b"heic", &n(0), b"mif1heic"]);
        let build = |start: usize| {
            let (mut at, mut iloc, mut iinf) = (start, vec![], vec![]);
            for (id, entry, data) in items {
                iloc.extend([&id.to_be_bytes()[..], &[0, 0, 0, 1], &n(at), &n(data.len())].concat());
                iinf.extend(bx(b"infe", &[&n(2 << 24), &id.to_be_bytes(), &[0, 0], entry]));
                at += data.len();
            }
            let count = (items.len() as u16).to_be_bytes();
            let ipco = bx(b"ipco", &[&bx(b"ispe", &[&n(0), &n(40), &n(20)]), &bx(b"crtt", &[&n(0), &[9; 8]]), &bx(b"irot", &[&[3]])]);
            bx(
                b"meta",
                &[
                    &n(0),
                    &hdlr(b"pict", b"Camera Maker"),
                    &bx(b"pitm", &[&n(0), &[0, 1]]),
                    &bx(b"iloc", &[&n(0), &[0x44, 0x00], &count, &iloc]),
                    &bx(b"iinf", &[&n(0), &count, &iinf]),
                    &bx(b"iprp", &[&ipco, &bx(b"ipma", &[&n(0), &n(1), &[0, 1, 2, 0x81, 0x83]])]),
                    &bx(b"udta", &[SECRET]),
                ],
            )
        };
        let meta = build(ftyp.len() + build(0).len() + 8);
        let data: Vec<&[u8]> = items.iter().map(|i| i.2).collect();
        [ftyp, meta, bx(b"mdat", &data), tail.to_vec()].concat()
    }

    #[test]
    fn heic_items_that_are_not_pictures_are_emptied() {
        let exif = [b"\0\0\0\x06Exif\0\0MM\0\x2a".as_slice(), SECRET, SECRET].concat();
        let xmp = [b"<x:xmpmeta><exif:GPSLatitude>".as_slice(), SECRET].concat();
        let items: &[(u16, &[u8], &[u8])] = &[
            (1, b"hvc1\0", b"CODED-PICTURE"),
            (2, b"Exif\0", &exif),
            (3, b"mimename\0application/rdf+xml\0", &xmp),
            (4, b"hvc1thumbnail name\0", b"CODED-THUMB"),
        ];
        // A short video of the same moment after the photo.
        let clip = movie(false, b"", |_| vec![]);
        let src = photo(items, &clip);
        let mut out = src.clone();
        assert!(clean_heif(&mut out));
        assert_eq!(out.len(), src.len());
        for gone in [SECRET, b"SECRET", b"GPSLatitude", b"Camera", b"crtt", b"thumbnail name", b"moov", PICTURE] {
            assert!(has(&src, gone) && !has(&out, gone), "{:?}", String::from_utf8_lossy(gone));
        }
        let at = position(&src, &exif);
        assert_eq!(&out[at..at + EMPTY_EXIF.len()], EMPTY_EXIF);
        assert!(has(&out, EMPTY_XMP));
        // Pictures, their places and the rotation are the same bytes.
        for same in [b"CODED-PICTURE".as_slice(), b"CODED-THUMB", b"iloc", b"irot", b"ispe", b"ipma"] {
            assert_eq!(position(&out, same), position(&src, same));
        }
        let iloc = position(&src, b"iloc");
        assert_eq!(out[iloc..iloc + 12 + 14 * 4], src[iloc..iloc + 12 + 14 * 4]);
        let mut again = out.clone();
        assert!(clean_heif(&mut again) && again == out);

        // The main item is no picture we know: refused.
        assert!(!clean_heif(&mut photo(&[(1, b"jpeg\0", b"JPEG")], b"")));
        // An Exif item said to be outside the media data.
        let mut bad = photo(items, b"");
        bad[iloc + 12 + 14 + 6..][..4].copy_from_slice(&n(4));
        assert!(!clean_heif(&mut bad));
        // A video is not a photo, nor the other way round.
        assert!(!clean_heif(&mut clip.clone()) && !clean_video(&mut photo(items, b"")));
    }

    /// An element of a Matroska file.
    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let id: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        [&id[..], &(0x1000_0000 | body.len() as u32).to_be_bytes(), body].concat()
    }

    fn webm(live: bool) -> Vec<u8> {
        let info = [
            el(TIMESTAMP_SCALE, &[0x0F, 0x42, 0x40]),
            el(0x4461, &[0xE1; 8]),
            el(0x7BA9, b"SECRET title"),
            el(MUXING_APP, b"SECRET muxer"),
            el(WRITING_APP, b"SECRET phone"),
        ];
        let track = [el(0xD7, &[1]), el(TRACK_TYPE, &[1]), el(0x536E, b"SECRET track"), el(0x86, b"V_VP8")];
        let open = |id: u32| [&id.to_be_bytes()[..], &[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]].concat();
        let blocks = [el(0xE7, &[0]), el(0xA3, b"BLOCK-1"), el(0xA3, b"BLOCK-2")].concat();
        let cluster = if live { [open(CLUSTER), blocks].concat() } else { el(CLUSTER, &blocks) };
        let body = [
            el(INFO, &info.concat()),
            el(VOID, b"SECRET left over"),
            el(TRACK_LIST, &el(TRACK_ENTRY, &track.concat())),
            cluster.clone(),
            cluster,
            el(TAGS, b"SECRET tags"),
            el(ATTACHMENTS, b"SECRET cover"),
        ]
        .concat();
        let segment = if live { [open(SEGMENT), body].concat() } else { el(SEGMENT, &body) };
        [el(EBML_ID, &el(0x4282, b"webm")), segment].concat()
    }

    #[test]
    fn webm_tags_title_and_dates_go() {
        for live in [false, true] {
            let src = webm(live);
            let out = cleaned(&src);
            assert!(has(&src, b"SECRET") && has(&src, &[0xE1; 8]));
            assert!(!has(&out, b"SECRET") && !has(&out, &[0xE1; 8]), "live: {live}");
            for same in [b"BLOCK-1".as_slice(), b"BLOCK-2", b"V_VP8", &TIMESTAMP_SCALE.to_be_bytes()[1..]] {
                let places = |f: &[u8]| f.windows(same.len()).enumerate().filter(|(_, w)| *w == same).map(|(i, _)| i).collect::<Vec<_>>();
                assert_eq!(places(&out), places(&src));
            }
            // A recording cut short in the middle of a block.
            let cut = src.windows(7).rposition(|w| w == b"BLOCK-2").unwrap() + 3;
            assert!(!has(&cleaned(&src[..cut]), b"SECRET"));
        }
        // A telemetry track.
        let mut src = webm(false);
        let at = src.windows(5).position(|w| w == [0x83, 0x10, 0, 0, 1]).unwrap() + 5;
        src[at] = TYPE_METADATA as u8;
        assert!(!clean_video(&mut src));
    }

    #[test]
    fn void_elements_of_any_length() {
        for len in 2..200 {
            let mut data = vec![1u8; len];
            void_element(&mut data, 0, len).unwrap();
            let e = element(&data, 0, len).unwrap();
            assert_eq!((e.id, whole(&e, len)), (VOID, Some(len)));
        }
    }

    #[test]
    fn what_is_not_understood_is_refused() {
        for bad in [b"".as_slice(), b"clip", b"RIFF\x10\0\0\0AVI LIST", b"\x47\x40\0\x10 transport stream", &EBML, b"\0\0\0\x08ftyp", b"\0\0\0\x01ftyp\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF"] {
            assert!(!clean_video(&mut bad.to_vec()), "{bad:?}");
            assert!(!clean_heif(&mut bad.to_vec()), "{bad:?}");
        }
        // Cut inside the header at the end.
        let src = movie(false, b"", |_| vec![]);
        assert!(!clean_video(&mut src[..src.len() - 20].to_vec()));
        // A compressed header hides what is in it.
        assert!(!clean_video(&mut movie(false, b"", |_| vec![bx(b"cmov", &[SECRET])])));
    }

    /// A table may claim billions of samples, chunks or items: only what is there is read.
    #[test]
    fn huge_counts_cost_nothing() {
        let src = movie(false, b"GPS-SAMPLE-1GPS-SAMPLE-2", |at| vec![trak(2, b"meta", at, 12, false, &[])]);
        for table in [b"stsz", b"stsc", b"stco", b"stsd", b"dref"] {
            let at = src.windows(4).rposition(|w| w == table).unwrap();
            for skip in [4, 8, 12, 16, 20] {
                let mut bad = src.clone();
                if let Some(b) = bad.get_mut(at + skip..at + skip + 4) {
                    b.fill(0xFF);
                }
                let _ = clean_video(&mut bad);
            }
        }
        let src = photo(&[(1, b"hvc1\0", b"CODED"), (2, b"Exif\0", SECRET)], b"");
        let at = position(&src, b"iloc");
        for skip in 4..40 {
            let mut bad = src.clone();
            bad[at + skip..at + skip + 2].fill(0xFF);
            let _ = clean_heif(&mut bad);
        }
    }

    #[test]
    fn random_damage_never_panics() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        let seeds = [
            movie(false, b"GPS-SAMPLE-1GPS-SAMPLE-2", |at| vec![trak(2, b"meta", at, 12, false, &[]), bx(b"udta", &[SECRET])]),
            movie(true, b"", |_| vec![]),
            photo(&[(1, b"hvc1\0", b"CODED"), (2, b"Exif\0", SECRET)], b"tail of a phone"),
            webm(false),
            webm(true),
        ];
        for round in 0..20_000 {
            let mut data = seeds[round % seeds.len()].clone();
            for _ in 0..rng.random_range(1..6) {
                let i = rng.random_range(0..data.len());
                match rng.random_range(0..4) {
                    0 => data.truncate(i.max(1)),
                    1 => data[i] = 0xFF,
                    2 => data[i] = 0,
                    _ => data[i] = rng.random(),
                }
            }
            for clean in [clean_video, clean_heif] {
                let mut out = data.clone();
                if clean(&mut out) {
                    let mut again = out.clone();
                    assert!(out.len() == data.len() && clean(&mut again) && again == out);
                }
            }
        }
    }
}
