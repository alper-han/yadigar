//! Local, offline previews: thumbnails, full previews, ffmpeg frames, QR codes.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib};
use qrcodegen::{QrCode, QrCodeEcc};

use crate::classify::{self, Kind};
use crate::config;
use crate::highlight;
use crate::store::Entry;

/// The widest image cell, in logical pixels.
const THUMB_SHORT: i32 = 160;
const FULL_BOX: (i32, i32) = (1000, 800);
const MAX_PIXELS: i64 = 50_000_000;
const MAX_PICTURE_FILE: usize = 100 * 1024 * 1024;
const TEXT_MAX_CHARS: usize = 1_000_000;
const QR_MAX_BYTES: usize = 2900;
const QR_TARGET_PX: usize = 512;
const QR_QUIET: usize = 4;
const THUMB_CACHE: usize = 64;
const THUMB_BYTES: usize = 32 * 1024 * 1024;
const MAX_FRAME_BYTES: u64 = 8 * 1024 * 1024;
const FF_TIMEOUT: Duration = Duration::from_secs(20);
const WAVE_RGB: [u8; 3] = [0xcb, 0xa6, 0xf7];

/// Decoded pixels, built off the main thread.
pub struct Raw {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    bytes: glib::Bytes,
}

impl Raw {
    pub fn texture(&self) -> gdk::Texture {
        let format = if self.alpha {
            gdk::MemoryFormat::R8g8b8a8
        } else {
            gdk::MemoryFormat::R8g8b8
        };
        gdk::MemoryTexture::new(self.width, self.height, format, &self.bytes, self.stride).upcast()
    }
}

/// Cover an image cell of the grid at `monitor` scale. The long side allows
/// screenshots of two monitors or of a long page, but stays bounded.
fn thumb_fit(w: i32, h: i32, monitor: i32) -> (i32, i32) {
    let short = f64::from(THUMB_SHORT * monitor.clamp(1, 4));
    let scale = (short / f64::from(w.min(h)))
        .min(4.0 * short / f64::from(w.max(h)))
        .min(1.0);
    scaled(w, h, scale)
}

fn full_fit(w: i32, h: i32) -> (i32, i32) {
    let s = (f64::from(FULL_BOX.0) / f64::from(w))
        .min(f64::from(FULL_BOX.1) / f64::from(h))
        .min(1.0);
    scaled(w, h, s)
}

fn scaled(w: i32, h: i32, s: f64) -> (i32, i32) {
    (
        ((f64::from(w) * s).round() as i32).max(1),
        ((f64::from(h) * s).round() as i32).max(1),
    )
}

/// Decode an untrusted image, scaled while loading; images over 50 MP are refused.
fn decode(data: &[u8], fit: impl Fn(i32, i32) -> (i32, i32) + Copy + 'static) -> Option<Raw> {
    // The incremental PNG loader can return a partially filled pixbuf and
    // successful close even in the middle of IDAT. A complete PNG ends in IEND.
    if data.starts_with(b"\x89PNG\r\n\x1a\n") && !data.ends_with(b"\0\0\0\0IEND\xaeB`\x82") {
        return None;
    }
    let loader = classify::raster_loader(data)?;
    let refused = Rc::new(Cell::new(false));
    let flag = refused.clone();
    loader.connect_size_prepared(move |loader, w, h| {
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > MAX_PIXELS {
            flag.set(true);
            loader.set_size(1, 1);
            return;
        }
        let (tw, th) = fit(w, h);
        if (tw, th) != (w, h) {
            loader.set_size(tw, th);
        }
    });
    let written = data
        .chunks(64 * 1024)
        .all(|chunk| !refused.get() && loader.write(chunk).is_ok());
    if loader.close().is_err() || !written || refused.get() {
        return None;
    }
    let pixbuf = loader.pixbuf()?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    if pixbuf.bits_per_sample() != 8 {
        return None;
    }
    // Not every pixbuf plugin honors the requested decode size.
    let (w, h) = fit(pixbuf.width(), pixbuf.height());
    let pixbuf = if (w, h) != (pixbuf.width(), pixbuf.height()) {
        pixbuf.scale_simple(w, h, gdk_pixbuf::InterpType::Bilinear)?
    } else {
        pixbuf
    };
    Some(Raw {
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride() as usize,
        alpha: pixbuf.has_alpha(),
        bytes: pixbuf.read_pixel_bytes(),
    })
}

// ------------------------------------------------------------ thumbnails

struct Job {
    entry: Entry,
    scale: i32,
    alive: Box<dyn Fn() -> bool>,
    done: Box<dyn FnOnce(&gdk::Texture)>,
}

#[derive(Default)]
struct Thumbs {
    cache: VecDeque<(String, gdk::Texture, usize)>,
    bytes: usize,
    queue: VecDeque<Job>,
    busy: bool,
}

thread_local! {
    static THUMBS: RefCell<Thumbs> = RefCell::default();
}

/// The highest scale of any monitor. The panel asks for thumbnails before it
/// is mapped, when its own scale is not known yet.
fn monitor_scale() -> i32 {
    let monitors = gdk::Display::default().map(|display| display.monitors());
    monitors
        .iter()
        .flat_map(|list| list.iter::<gdk::Monitor>())
        .filter_map(|monitor| Some(monitor.ok()?.scale_factor()))
        .max()
        .unwrap_or(1)
}

/// Thumbnail of an image item; one decode at a time, newest 64 cached.
/// `alive` is checked before decoding and before `done` runs.
pub fn thumbnail(
    entry: &Entry,
    alive: impl Fn() -> bool + 'static,
    done: impl FnOnce(&gdk::Texture) + 'static,
) {
    let cached = THUMBS.with_borrow_mut(|t| {
        let i = t.cache.iter().position(|(k, ..)| k == &entry.key)?;
        let hit = t.cache.remove(i)?;
        let texture = hit.1.clone();
        t.cache.push_back(hit);
        Some(texture)
    });
    if let Some(texture) = cached {
        done(&texture);
        return;
    }
    THUMBS.with_borrow_mut(|t| {
        // Rapid searches and tab changes can unbind cells faster than the
        // single decoder consumes work. Drop their payloads before queuing more.
        t.queue.retain(|job| (job.alive)());
        t.queue.push_back(Job {
            entry: entry.clone(),
            scale: monitor_scale(),
            alive: Box::new(alive),
            done: Box::new(done),
        })
    });
    pump();
}

fn pump() {
    let job = THUMBS.with_borrow_mut(|t| {
        if t.busy {
            return None;
        }
        while let Some(job) = t.queue.pop_front() {
            if (job.alive)() {
                t.busy = true;
                return Some(job);
            }
        }
        None
    });
    let Some(job) = job else {
        return;
    };
    glib::spawn_future_local(async move {
        let key = job.entry.key.clone();
        let entry = job.entry;
        let fit = move |w, h| thumb_fit(w, h, job.scale);
        let raw = gio::spawn_blocking(move || decode(&entry.content().ok()?.data, fit))
            .await
            .ok()
            .flatten();
        if let Some(raw) = raw
            && (job.alive)()
        {
            let texture = raw.texture();
            THUMBS.with_borrow_mut(|t| {
                let bytes = raw.bytes.len();
                t.cache.push_back((key, texture.clone(), bytes));
                t.bytes += bytes;
                while t.cache.len() > THUMB_CACHE || t.bytes > THUMB_BYTES {
                    let (_, _, removed) = t.cache.pop_front().expect("nonempty cache");
                    t.bytes -= removed;
                }
            });
            (job.done)(&texture);
        }
        THUMBS.with_borrow_mut(|t| t.busy = false);
        pump();
    });
}

/// A removed item must not stay cached just because the panel is still open.
pub fn retain_thumbnails(keep: impl Fn(&str) -> bool) {
    THUMBS.with_borrow_mut(|t| {
        t.queue.retain(|job| (job.alive)());
        t.cache.retain(|(key, _, size)| {
            if keep(key) {
                true
            } else {
                t.bytes -= size;
                false
            }
        });
    });
}

/// Drop cached thumbnails and queued work (window hidden).
pub fn clear_thumbnails() {
    THUMBS.with_borrow_mut(|t| {
        t.cache.clear();
        t.bytes = 0;
        t.queue.clear();
    });
}

// ------------------------------------------------------------ full preview

pub enum Body<T = gdk::Texture> {
    Text(String),
    Markup(String),
    Image(T, Option<String>),
    Nothing,
}

// GTK lays out an entire paragraph even when only its first rows are visible.
// Bound pathological paragraphs in the preview, never in the clipboard payload.
const PREVIEW_LINE_BYTES: usize = 512;
// Each newline creates a GTK text-buffer paragraph, even if it is empty.
const PREVIEW_MAX_LINES: usize = 16_384;

fn append_lines(out: &mut String, text: &str) {
    for mut line in text.split_inclusive('\n') {
        while line.trim_end_matches('\n').len() > PREVIEW_LINE_BYTES {
            let end = line.floor_char_boundary(PREVIEW_LINE_BYTES);
            out.push_str(&line[..end]);
            out.push('\n');
            line = &line[end..];
        }
        out.push_str(line);
    }
}

fn cut_text(text: Cow<'_, str>) -> String {
    let mut visible = text.as_ref();
    if visible.len() > TEXT_MAX_CHARS
        && let Some((i, _)) = visible.char_indices().nth(TEXT_MAX_CHARS)
    {
        visible = &visible[..i];
    }
    if visible.len() >= PREVIEW_MAX_LINES {
        let bytes = visible.as_bytes();
        let mut breaks = memchr::memchr2_iter(b'\r', b'\n', bytes)
            .filter(|&i| bytes[i] != b'\n' || i == 0 || bytes[i - 1] != b'\r');
        if let Some(i) = breaks.nth(PREVIEW_MAX_LINES - 1) {
            visible = &visible[..i];
        }
    }
    let end = visible.len();
    if end == text.len()
        && !visible.contains('\r')
        && (visible.len() <= PREVIEW_LINE_BYTES
            || visible.lines().all(|line| line.len() <= PREVIEW_LINE_BYTES))
    {
        return text.into_owned();
    }
    let mut result = String::with_capacity(visible.len() + "\n…".len());
    let mut start = 0;
    for i in memchr::memchr_iter(b'\r', visible.as_bytes()) {
        append_lines(&mut result, &visible[start..i]);
        result.push('\n');
        start = i + 1 + usize::from(visible.as_bytes().get(i + 1) == Some(&b'\n'));
    }
    append_lines(&mut result, &visible[start..]);
    if end < text.len() {
        result.push_str("\n…");
    }
    result
}

fn build_body(entry: &Entry, dark: bool, cancel: &gio::Cancellable) -> Body<Raw> {
    let Ok(content) = entry.content() else {
        return Body::Nothing;
    };
    let data = content.data.as_ref();
    let kind = entry.summary.kind;
    if kind == Kind::Image {
        return decode(data, full_fit).map_or(Body::Nothing, |r| Body::Image(r, None));
    }
    let Some(text) = classify::plain_text(&entry.mime, data) else {
        return Body::Nothing;
    };
    if kind == Kind::Code {
        // Minified code can force GTK to shape thousands of styled runs in
        // one paragraph. Use the bounded plain layout, retaining monospace.
        let code = highlight::prefix(&text);
        if code.len() > 4096 && code.lines().any(|line| line.len() > 4096) {
            return Body::Markup(glib::markup_escape_text(&cut_text(code.into())).into());
        }
        return Body::Markup(highlight::markup(code, dark));
    }
    if kind.is_file() {
        let mut paths = classify::local_paths(data);
        if let Some(path) = paths.next()
            && paths.next().is_none()
            && let Some(raw) = file_image(&path, cancel)
        {
            return Body::Image(raw, Some(text.into_owned()));
        }
    }
    Body::Text(cut_text(text))
}

/// Do all heavy work off the GTK thread, including QR encoding.
pub async fn full(entry: Entry, dark: bool, as_qr: bool, cancel: gio::Cancellable) -> Body {
    let worker = cancel.clone();
    let raw = gio::spawn_blocking(move || {
        if worker.is_cancelled() {
            Body::Nothing
        } else if as_qr {
            qr(&entry).map_or(Body::Nothing, |r| Body::Image(r, None))
        } else {
            build_body(&entry, dark, &worker)
        }
    })
    .await
    .unwrap_or(Body::Nothing);
    if cancel.is_cancelled() {
        return Body::Nothing;
    }
    match raw {
        Body::Text(t) => Body::Text(t),
        Body::Markup(m) => Body::Markup(m),
        Body::Image(raw, caption) => Body::Image(raw.texture(), caption),
        Body::Nothing => Body::Nothing,
    }
}

fn file_image(path: &Path, cancel: &gio::Cancellable) -> Option<Raw> {
    match classify::file_media(path)? {
        Kind::Image => {
            let data = config::read_regular(path, MAX_PICTURE_FILE).ok()?;
            decode(&data, full_fit)
        }
        kind @ (Kind::Video | Kind::Audio) => {
            let png = if kind == Kind::Video {
                video_frame(path, cancel)
            } else {
                waveform(path, cancel)
            }?;
            let raw = decode(&png, full_fit)?;
            if kind == Kind::Audio {
                tint(raw)
            } else {
                Some(raw)
            }
        }
        _ => None,
    }
}

/// White-on-black waveform → accent-colored, transparent background.
fn tint(raw: Raw) -> Option<Raw> {
    let channels = if raw.alpha { 4 } else { 3 };
    let src = raw.bytes.as_ref();
    let mut out = Vec::with_capacity((raw.width * raw.height * 4) as usize);
    for y in 0..raw.height as usize {
        let row = src.get(y * raw.stride..)?;
        for x in 0..raw.width as usize {
            let px = row.get(x * channels..x * channels + 3)?;
            let level = ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8;
            out.extend_from_slice(&WAVE_RGB);
            out.push(level);
        }
    }
    Some(Raw {
        width: raw.width,
        height: raw.height,
        stride: raw.width as usize * 4,
        alpha: true,
        bytes: glib::Bytes::from_owned(out),
    })
}

fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
}

/// Plain-text heads (playlists, concat scripts) never go to ffmpeg.
fn text_like(head: &[u8]) -> bool {
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

/// Run ffmpeg on a local file passed as its stdin; PNG bytes or `None`.
fn ffmpeg(path: &Path, pre: &[&str], post: &[&str], cancel: &gio::Cancellable) -> Option<Vec<u8>> {
    if cancel.is_cancelled() {
        return None;
    }
    let exe = find_program("ffmpeg")?;
    let (file, _) = config::open_regular(path).ok()?;
    let mut head = [0u8; 4096];
    let n = file.read_at(&mut head, 0).ok()?;
    if text_like(&head[..n]) {
        return None;
    }
    let mut child = Command::new(exe)
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-probesize",
            "4000000",
            "-analyzeduration",
            "2000000",
            "-threads",
            "1",
        ])
        .args(pre)
        // fd: is seekable for a regular file but cannot open another file or URL.
        .args(["-protocol_whitelist", "fd", "-i", "fd:"])
        .args(post)
        .stdin(Stdio::from(file))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear()
        .env("LC_ALL", "C")
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        let ok = (&mut stdout)
            .take(MAX_FRAME_BYTES + 1)
            .read_to_end(&mut out)
            .is_ok();
        (ok && out.len() as u64 <= MAX_FRAME_BYTES).then_some(out)
    });
    let deadline = Instant::now() + FF_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if !cancel.is_cancelled() && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok().flatten()?;
    (status?.success() && !out.is_empty()).then_some(out)
}

fn video_frame(path: &Path, cancel: &gio::Cancellable) -> Option<Vec<u8>> {
    let (w, h) = FULL_BOX;
    let scale =
        format!("scale=w='min(iw\\,{w})':h='min(ih\\,{h})':force_original_aspect_ratio=decrease");
    let post = [
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        "1",
        "-vf",
        &scale,
        "-f",
        "image2pipe",
        "-c:v",
        "png",
        "-",
    ];
    // A frame after 1 s, else (very short clips) the first frame.
    ffmpeg(path, &["-ss", "1"], &post, cancel).or_else(|| ffmpeg(path, &[], &post, cancel))
}

fn waveform(path: &Path, cancel: &gio::Cancellable) -> Option<Vec<u8>> {
    let graph = format!(
        "[0:a:0]aformat=channel_layouts=mono,showwavespic=s={}x240:colors=white:scale=sqrt[w]",
        FULL_BOX.0
    );
    ffmpeg(
        path,
        &["-t", "300"],
        &[
            "-filter_complex",
            &graph,
            "-map",
            "[w]",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "-",
        ],
        cancel,
    )
}

// ------------------------------------------------------------ QR codes

/// QR code of a text-like item, black on white with a quiet zone.
fn qr(entry: &Entry) -> Option<Raw> {
    if entry.summary.kind.is_file() || entry.summary.kind == Kind::Image {
        return None;
    }
    if entry.mime == crate::normalize::PLAIN_UTF8
        && !entry.summary.html
        && entry.size() > QR_MAX_BYTES
    {
        return None;
    }
    let content = entry.content().ok()?;
    let text = classify::plain_text(&entry.mime, &content.data)?;
    if text.is_empty() || text.len() > QR_MAX_BYTES {
        return None;
    }
    let code = QrCode::encode_text(&text, QrCodeEcc::Medium)
        .or_else(|_| QrCode::encode_text(&text, QrCodeEcc::Low))
        .ok()?;
    let size = code.size() as usize;
    let total = size + 2 * QR_QUIET;
    let scale = (QR_TARGET_PX / total).max(1);
    let px = total * scale;
    let mut pixels = vec![255u8; px * px * 3];
    for y in 0..size {
        for x in 0..size {
            if !code.get_module(x as i32, y as i32) {
                continue;
            }
            for dy in 0..scale {
                let row = ((y + QR_QUIET) * scale + dy) * px;
                let start = (row + (x + QR_QUIET) * scale) * 3;
                pixels[start..start + scale * 3].fill(0);
            }
        }
    }
    Some(Raw {
        width: px as i32,
        height: px as i32,
        stride: px * 3,
        alpha: false,
        bytes: glib::Bytes::from_owned(pixels),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::make_entry;

    #[test]
    fn fits_and_text_sniffing() {
        assert_eq!(thumb_fit(3840, 1080, 1), (569, 160));
        assert_eq!(thumb_fit(1280, 5000, 1), (160, 625));
        assert_eq!(thumb_fit(1920, 1080, 1), (284, 160));
        assert_eq!(thumb_fit(1920, 1080, 2), (569, 320));
        assert_eq!(thumb_fit(1, 50_000_000, 2), (1, 1280));
        assert_eq!(thumb_fit(300, 200, 2), (300, 200));
        assert_eq!(full_fit(2000, 800), (1000, 400));
        assert_eq!(full_fit(10, 10), (10, 10));
        assert!(text_like(b"#EXTM3U\nfile.mp3"));
        assert!(!text_like(b"\x1aE\xdf\xa3\x00"));
    }

    #[test]
    fn qr_only_for_short_text() {
        let url = make_entry("text/plain", b"https://example.org/demo".to_vec(), 0).unwrap();
        let raw = qr(&url).unwrap();
        assert_eq!(raw.width, raw.height);
        assert!(raw.bytes[..raw.stride * QR_QUIET].iter().all(|&b| b == 255));
        let padded = make_entry("text/plain", b" https://example.org/demo ".to_vec(), 0).unwrap();
        assert_ne!(raw.bytes, qr(&padded).unwrap().bytes);
        assert!(raw.bytes.contains(&0));
        let long = make_entry("text/plain", "x".repeat(3000).into_bytes(), 0).unwrap();
        assert!(qr(&long).is_none());
    }

    #[test]
    fn preview_limits_and_raster_only_decoding() {
        let pixbuf =
            gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, true, 8, 1200, 60).unwrap();
        pixbuf.fill(0x778899ff);
        let png = pixbuf.save_to_bufferv("png", &[]).unwrap();
        let raw = decode(&png, |w, h| thumb_fit(w, h, 1)).unwrap();
        assert_eq!((raw.width, raw.height), (640, 32));
        assert!(decode(&png[..png.len() / 2], full_fit).is_none());
        assert!(decode(b"<svg width='1' height='1'/>", full_fit).is_none());
        assert_eq!(cut_text("a\r\nb\rc".into()), "a\nb\nc");
        assert_eq!(cut_text("ş\r\r\nç\r".into()), "ş\n\nç\n");
        let long = format!("{}şz", "a".repeat(TEXT_MAX_CHARS - 1));
        assert!(cut_text(long.into()).ends_with("ş\n…"));
        let exact = "ş".repeat(TEXT_MAX_CHARS);
        let displayed = cut_text(exact.as_str().into());
        assert!(
            displayed
                .lines()
                .all(|line| line.len() <= PREVIEW_LINE_BYTES)
        );
        assert_eq!(displayed.replace('\n', ""), exact);
    }

    #[test]
    fn newline_heavy_previews_count_crlf_once_and_mark_truncation() {
        for newline in ["\n", "\r", "\r\n"] {
            let prefix = newline.repeat(PREVIEW_MAX_LINES - 1);
            let input = format!("{prefix}last{newline}hidden");
            let rendered = cut_text(input.into());
            assert_eq!(rendered.lines().count(), PREVIEW_MAX_LINES + 1);
            assert!(rendered.ends_with("last\n…"));
        }
    }

    #[test]
    fn minified_json_preview_bounds_layout_and_escapes_markup() {
        let json = format!("[{}\"<ç&>\"]", "1,".repeat(19_000));
        let entry = make_entry("text/plain", json.as_bytes().to_vec(), 0).unwrap();
        let Body::Markup(markup) = build_body(&entry, false, &gio::Cancellable::new()) else {
            panic!("expected code preview");
        };
        let (_, text, _) = gtk::pango::parse_markup(&markup, '\0').unwrap();
        assert!(text.lines().all(|line| line.len() <= PREVIEW_LINE_BYTES));
        assert_eq!(text.replace('\n', ""), json);
        assert_eq!(entry.content().unwrap().data.as_ref(), json.as_bytes());
    }

    #[test]
    fn long_preview_preserves_unicode_and_original_clipboard_bytes() {
        let original = format!("{}ç東京\r\nnext", "x".repeat(PREVIEW_LINE_BYTES - 1));
        let entry = make_entry("text/plain", original.as_bytes().to_vec(), 0).unwrap();
        let Body::Text(text) = build_body(&entry, false, &gio::Cancellable::new()) else {
            panic!("expected a plain preview");
        };
        assert!(text.ends_with("\nç東京\nnext"));
        assert_eq!(entry.content().unwrap().data.as_ref(), original.as_bytes());
    }

    #[test]
    fn media_previews_use_only_regular_binary_files() {
        let dir = config::temp_dir();
        let path = dir.join("list.mp4");
        fs::write(&path, b"#EXTM3U\nnonexistent.mp4").unwrap();
        assert!(file_image(&path, &gio::Cancellable::new()).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
