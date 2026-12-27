use anyhow::{bail, ensure, Context, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

type Tag = [u8; 4];
type Boxes<'a> = Vec<(Tag, &'a [u8])>;

fn header(reader: &mut impl Read, remaining: u64) -> Result<(Tag, u64, u64)> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    let tag = bytes[4..].try_into()?;
    let mut size = u32::from_be_bytes(bytes[..4].try_into()?) as u64;
    let mut len = 8;
    if size == 1 {
        reader.read_exact(&mut bytes)?;
        size = u64::from_be_bytes(bytes);
        len = 16;
    } else if size == 0 {
        size = remaining;
    }
    ensure!(size >= len && size <= remaining, "MP4 區塊長度錯誤");
    Ok((tag, size, len))
}

fn children(mut bytes: &[u8]) -> Result<Boxes<'_>> {
    let mut result = Vec::new();
    while !bytes.is_empty() {
        let (tag, size, len) = header(&mut &bytes[..], bytes.len() as u64)?;
        result.push((tag, &bytes[len as usize..size as usize]));
        bytes = &bytes[size as usize..];
    }
    Ok(result)
}

fn get<'a>(boxes: &Boxes<'a>, tag: &[u8; 4]) -> Option<&'a [u8]> {
    boxes
        .iter()
        .find(|(key, _)| key == tag)
        .map(|(_, value)| *value)
}

fn append(buffer: &mut Vec<u8>, tag: &Tag, bytes: &[u8]) -> Result<()> {
    let size = u32::try_from(bytes.len() + 8)?;
    buffer.extend(size.to_be_bytes());
    buffer.extend(tag);
    buffer.extend(bytes);
    Ok(())
}

struct Movie {
    data: Vec<u8>,
    start: u64,
    end: u64,
    length: u64,
    open_ended: bool,
}

fn movie(file: &mut File) -> Result<Movie> {
    let length = file.metadata()?.len();
    let mut offset = 0;
    let mut found = None;
    let mut media = false;
    while offset < length {
        file.seek(SeekFrom::Start(offset))?;
        let (tag, size, len) = header(file, length - offset)?;
        match &tag {
            b"mdat" => media = true,
            b"moof" => bail!("不支援分段 MP4"),
            b"moov" => {
                ensure!(found.is_none() && size <= 128 * 1024 * 1024, "影片索引異常");
                let mut data = vec![0; (size - len) as usize];
                file.read_exact(&mut data)?;
                found = Some(Movie {
                    data,
                    start: offset,
                    end: offset + size,
                    length,
                    open_ended: false,
                });
            }
            _ => {}
        }
        if offset + size == length {
            file.seek(SeekFrom::Start(offset))?;
            let mut first = [0; 4];
            file.read_exact(&mut first)?;
            if let Some(m) = &mut found {
                m.open_ended = first == [0; 4] && tag != *b"moov";
            }
        }
        offset += size;
    }
    ensure!(media, "找不到影片資料");
    found.context("找不到 MP4 影片索引")
}

fn time_width(bytes: &[u8]) -> Result<usize> {
    match bytes.first() {
        Some(0) => Ok(4),
        Some(1) => Ok(8),
        _ => bail!("不支援的拍攝時間格式"),
    }
}

#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub codec: String,
    pub depth: Option<u8>,
    pub width: u16,
    pub height: u16,
    pub fps: Option<f64>,
    pub capture: CaptureDetails,
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}

fn average_fps(table: &[u8], scale: u32) -> Option<f64> {
    let count = u32_at(table, 4)? as usize;
    let entries = table.get(8..)?.chunks_exact(8);
    if entries.len() < count { return None; }
    let mut frames = 0.;
    let mut ticks = 0.;
    for entry in entries.take(count) {
        let samples = f64::from(u32_at(entry, 0)?);
        frames += samples;
        ticks += samples * f64::from(u32_at(entry, 4)?);
    }
    (ticks > 0. && scale > 0).then(|| frames * f64::from(scale) / ticks)
}

fn video_track(track: &[u8]) -> Option<VideoInfo> {
    let track = children(track).ok()?;
    let media = children(get(&track, b"mdia")?).ok()?;
    if get(&media, b"hdlr")?.get(8..12)? != b"vide" { return None; }
    let header = get(&media, b"mdhd")?;
    let scale = u32_at(header, 4 + 2 * time_width(header).ok()?)?;
    let info = children(get(&media, b"minf")?).ok()?;
    let table = children(get(&info, b"stbl")?).ok()?;
    let fps = get(&table, b"stts").and_then(|data| average_fps(data, scale));
    let descriptions = children(get(&table, b"stsd")?.get(8..)?).ok()?;
    let (tag, entry) = descriptions.first()?;
    let width = u16::from_be_bytes(entry.get(24..26)?.try_into().ok()?);
    let height = u16::from_be_bytes(entry.get(26..28)?.try_into().ok()?);
    let config = entry.get(78..).and_then(|data| children(data).ok()).unwrap_or_default();
    let (codec, depth) = match tag {
        b"avc1" | b"avc3" => {
            let profile = get(&config, b"avcC").and_then(|data| data.get(1));
            ("H.264", match profile {
                Some(66 | 77 | 88 | 100) => Some(8),
                Some(110) => Some(10),
                _ => None,
            })
        }
        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => {
            let depth = get(&config, b"hvcC").and_then(|data| data.get(17)).map(|bits| 8 + (bits & 7));
            ("H.265", depth)
        }
        b"av01" => {
            let depth = get(&config, b"av1C").and_then(|data| data.get(2)).map(|bits| {
                if bits & 0x40 == 0 { 8 } else if bits & 0x20 != 0 { 12 } else { 10 }
            });
            ("AV1", depth)
        }
        b"vp09" => ("VP9", get(&config, b"vpcC").and_then(|data| data.get(6)).map(|bits| bits >> 4)),
        b"mp4v" => ("MPEG-4", None),
        b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => ("ProRes", None),
        _ => (std::str::from_utf8(tag).ok()?, None),
    };
    Some(VideoInfo { codec: codec.into(), depth, width, height, fps, capture: CaptureDetails::default() })
}

#[derive(Clone, Debug, Default)]
pub struct CaptureDetails {
    pub model: Option<String>,
    pub android: Option<String>,
    pub timezone: Option<String>,
    pub recorded: Option<String>,
    pub capture_fps: Option<f32>,
    pub cami: Option<String>,
}

fn readable_text(data: &[u8]) -> Option<String> {
    let value = std::str::from_utf8(data).ok()?.trim_matches(char::from(0)).trim();
    (!value.is_empty() && value.len() <= 100 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn capture_details(parts: &Boxes<'_>) -> CaptureDetails {
    let mut details = CaptureDetails::default();
    if let Some(user) = get(parts, b"udta").and_then(|data| children(data).ok()) {
        details.model = get(&user, b"auth").and_then(|data| data.get(6..)).and_then(readable_text);
        details.cami = get(&user, b"cami").and_then(|data| data.get(4..)).and_then(readable_text);
    }
    if let Some(meta) = get(parts, b"meta").and_then(|data| metadata(data).ok()) {
        for ((kind, key), value) in meta.entries {
            if &kind != b"mdta" { continue; }
            let Some(data) = children(value).ok().and_then(|items| get(&items, b"data")) else { continue };
            let Some(payload) = data.get(8..) else { continue };
            match key {
                b"com.apple.quicktime.model" => details.model = readable_text(payload).or(details.model),
                b"com.android.version" => details.android = readable_text(payload),
                b"com.samsung.android.utc_offset" => details.timezone = readable_text(payload),
                b"com.apple.quicktime.creationdate" => details.recorded = readable_text(payload),
                b"com.android.capture.fps" if u32_at(data, 0) == Some(23) => {
                    details.capture_fps = u32_at(payload, 0).map(f32::from_bits)
                        .filter(|fps| fps.is_finite() && *fps > 0.);
                }
                _ => {}
            }
        }
    }
    if details.recorded.is_none() {
        // MP4 creation timestamps use seconds since 1904-01-01 UTC.
        let utc = get(parts, b"mvhd").and_then(|header| times(header).ok())
            .map(|times| times[0]).filter(|time| *time > 0)
            .and_then(|time| i64::try_from(time).ok())
            .and_then(|time| chrono::DateTime::from_timestamp(time - 2_082_844_800, 0));
        if let Some(utc) = utc {
            let offset = details.timezone.as_deref().and_then(|value| {
                let bytes = value.as_bytes();
                if bytes.len() != 5 || !matches!(bytes[0], b'+' | b'-') { return None; }
                let hours = value.get(1..3)?.parse::<i32>().ok()?;
                let minutes = value.get(3..5)?.parse::<i32>().ok()?;
                if hours > 23 || minutes > 59 { return None; }
                let seconds = hours * 3600 + minutes * 60;
                chrono::FixedOffset::east_opt(if bytes[0] == b'-' { -seconds } else { seconds })
            });
            details.recorded = Some(match offset {
                Some(zone) => utc.with_timezone(&zone).format("%Y-%m-%d %H:%M:%S").to_string(),
                None => utc.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
            });
        }
    }
    details
}

pub fn inspect(path: &Path) -> (Option<f64>, Option<VideoInfo>) {
    let Ok(mut file) = File::open(path) else { return (None, None) };
    let Ok(movie) = movie(&mut file) else {
        return (None, None);
    };
    let Ok(parts) = children(&movie.data) else { return (None, None) };
    let mut info = parts.iter().filter(|(tag, _)| tag == b"trak").find_map(|(_, track)| video_track(track));
    if let Some(video) = &mut info {
        video.capture = capture_details(&parts);
    }
    (get(&parts, b"mvhd").and_then(duration), info)
}

pub fn duration_seconds(path: &Path) -> Option<f64> {
    let movie = movie(&mut File::open(path).ok()?).ok()?;
    duration(get(&children(&movie.data).ok()?, b"mvhd")?)
}

fn duration(header: &[u8]) -> Option<f64> {
    let width = time_width(header).ok()?;
    let offset = 4 + 2 * width;
    let timescale = u32::from_be_bytes(header.get(offset..offset + 4)?.try_into().ok()?);
    let raw = header.get(offset + 4..offset + 4 + width)?;
    let ticks = if width == 4 {
        let value = u32::from_be_bytes(raw.try_into().ok()?);
        if value == u32::MAX {
            return None;
        }
        u64::from(value)
    } else {
        u64::from_be_bytes(raw.try_into().ok()?)
    };
    if timescale == 0 || ticks == 0 || ticks == u64::MAX {
        return None;
    }
    Some(ticks as f64 / f64::from(timescale))
}

fn times(bytes: &[u8]) -> Result<[u64; 2]> {
    let width = time_width(bytes)?;
    let mut result = [0; 2];
    for (i, time) in result.iter_mut().enumerate() {
        let offset = 4 + i * width;
        let mut raw = [0; 8];
        raw[8 - width..].copy_from_slice(
            bytes
                .get(offset..offset + width)
                .context("時間欄位不完整")?,
        );
        *time = u64::from_be_bytes(raw);
    }
    Ok(result)
}

fn stamp(bytes: &[u8], times: [u64; 2]) -> Result<Vec<u8>> {
    let width = time_width(bytes)?;
    let mut result = bytes.to_vec();
    for (i, time) in times.into_iter().enumerate() {
        ensure!(
            width == 8 || time <= u32::MAX as u64,
            "拍攝時間超出影片格式範圍"
        );
        let offset = 4 + width * i;
        result
            .get_mut(offset..offset + width)
            .context("時間欄位不完整")?
            .copy_from_slice(&time.to_be_bytes()[8 - width..]);
    }
    Ok(result)
}

fn track(bytes: &[u8], times: [u64; 2]) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    for (tag, data) in children(bytes)? {
        match &tag {
            b"tkhd" => append(&mut output, &tag, &stamp(data, times)?)?,
            b"mdia" => {
                let mut media = Vec::new();
                for (key, value) in children(data)? {
                    if &key == b"mdhd" {
                        append(&mut media, &key, &stamp(value, times)?)?;
                    } else {
                        append(&mut media, &key, value)?;
                    }
                }
                append(&mut output, &tag, &media)?;
            }
            _ => append(&mut output, &tag, data)?,
        }
    }
    Ok(output)
}

const CAPTURE_BOXES: &[&Tag] = &[b"auth", b"smta", b"cami", b".xyz", b"\xa9xyz", b"\xa9day"];
const CAPTURE_KEYS: &[&[u8]] = &[
    b"com.android.version",
    b"com.samsung.android.utc_offset",
    b"com.apple.quicktime.creationdate",
    b"com.apple.quicktime.location.ISO6709",
    b"com.apple.quicktime.make",
    b"com.apple.quicktime.model",
];

struct Metadata<'a> {
    prefix: &'a [u8],
    parts: Boxes<'a>,
    entries: Vec<((Tag, &'a [u8]), &'a [u8])>,
}

fn metadata(bytes: &[u8]) -> Result<Metadata<'_>> {
    // Samsung sometimes omits the four-byte FullBox prefix.
    let offset = if bytes.get(4..8) == Some(b"hdlr") {
        0
    } else {
        4
    };
    let parts = children(bytes.get(offset..).context("中繼資料不完整")?)?;
    ensure!(
        get(&parts, b"hdlr").and_then(|h| h.get(8..12)) == Some(b"mdta"),
        "不支援的中繼資料格式"
    );
    let raw = get(&parts, b"keys").context("找不到中繼資料索引")?;
    let keys = children(raw.get(8..).context("索引不完整")?)?;
    ensure!(
        u32::from_be_bytes(raw[4..8].try_into()?) as usize == keys.len(),
        "索引數量錯誤"
    );
    let mut entries = Vec::new();
    for (index, value) in children(get(&parts, b"ilst").context("找不到中繼資料內容")?)? {
        let n = u32::from_be_bytes(index) as usize;
        ensure!(n > 0 && n <= keys.len(), "中繼資料索引錯誤");
        entries.push((keys[n - 1], value));
    }
    Ok(Metadata {
        prefix: &bytes[..offset],
        parts,
        entries,
    })
}

fn merge_meta(source: &[u8], target: Option<&[u8]>) -> Result<Vec<u8>> {
    let original = metadata(source)?;
    let mut result = metadata(target.unwrap_or(source))?;
    if target.is_none() {
        result.entries.clear();
    }
    for (key, value) in original.entries {
        if &key.0 != b"mdta" || !CAPTURE_KEYS.contains(&key.1) {
            continue;
        }
        if let Some(entry) = result
            .entries
            .iter_mut()
            .find(|(existing, _)| *existing == key)
        {
            entry.1 = value;
        } else {
            result.entries.push((key, value));
        }
    }
    let mut keys = vec![0; 4];
    keys.extend(u32::try_from(result.entries.len())?.to_be_bytes());
    let mut items = Vec::new();
    for (i, ((tag, name), value)) in result.entries.iter().enumerate() {
        append(&mut keys, tag, name)?;
        append(&mut items, &(i as u32 + 1).to_be_bytes(), value)?;
    }
    let mut output = result.prefix.to_vec();
    for (tag, bytes) in result.parts {
        let data = match &tag {
            b"keys" => &keys,
            b"ilst" => &items,
            _ => bytes,
        };
        append(&mut output, &tag, data)?;
    }
    Ok(output)
}

fn merge(original: &[u8], compressed: &[u8], strict: bool) -> Result<Vec<u8>> {
    let src = children(original)?;
    let dst = children(compressed)?;
    let times = times(get(&src, b"mvhd").context("找不到原片時間")?)?;
    ensure!(!strict || times[0] != 0, "原片缺少拍攝時間");
    let user = children(get(&src, b"udta").unwrap_or_default())?;
    ensure!(
        !strict || get(&user, b"smta").is_some() || get(&user, b"cami").is_some(),
        "原片缺少 Samsung 拍攝資料"
    );
    let mut tags = Vec::new();
    let mut copied = Vec::new();
    for &tag in CAPTURE_BOXES {
        if let Some(bytes) = get(&user, tag) {
            append(&mut tags, tag, bytes)?;
            copied.push(*tag);
        }
    }
    for (tag, value) in children(get(&dst, b"udta").unwrap_or_default())? {
        if !copied.contains(&tag) {
            append(&mut tags, &tag, value)?;
        }
    }
    let mut output = Vec::new();
    for (tag, data) in &dst {
        match tag {
            b"mvhd" if times[0] != 0 => append(&mut output, tag, &stamp(data, times)?)?,
            b"trak" if times[0] != 0 => append(&mut output, tag, &track(data, times)?)?,
            b"udta" | b"meta" => continue,
            _ => append(&mut output, tag, data)?,
        }
    }
    append(&mut output, b"udta", &tags)?;
    if let Some(source) = get(&src, b"meta").filter(|data| strict || metadata(data).is_ok()) {
        append(
            &mut output,
            b"meta",
            &merge_meta(source, get(&dst, b"meta"))?,
        )?;
    } else if let Some(target) = get(&dst, b"meta") {
        append(&mut output, b"meta", target)?;
    }
    Ok(output)
}

fn copy_range(input: &mut File, output: &mut File, size: u64) -> Result<()> {
    let copied = std::io::copy(&mut input.take(size), output)?;
    ensure!(copied == size, "讀取中斷，請確認壓縮片是否仍在寫入");
    Ok(())
}

#[derive(Debug, PartialEq)]
pub struct Capture {
    pub time: u64,
    pub boxes: Vec<(Tag, Vec<u8>)>,
    pub fields: Vec<(String, Vec<u8>)>,
}

pub fn capture(path: &Path) -> Result<Capture> {
    let movie = movie(&mut File::open(path)?)?;
    let parts = children(&movie.data)?;
    let time = times(get(&parts, b"mvhd").context("找不到原片時間")?)?[0];
    let user = children(get(&parts, b"udta").unwrap_or_default())?;
    let boxes = CAPTURE_BOXES
        .iter()
        .filter_map(|&tag| get(&user, tag).map(|data| (*tag, data.to_vec())))
        .collect();
    let mut fields = Vec::new();
    if let Some(meta) = get(&parts, b"meta").and_then(|raw| metadata(raw).ok()) {
        for ((kind, key), data) in meta.entries {
            if &kind == b"mdta" && CAPTURE_KEYS.contains(&key) {
                fields.push((String::from_utf8_lossy(key).into_owned(), data.to_vec()));
            }
        }
    }
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Capture {
        time,
        boxes,
        fields,
    })
}

pub fn process(original: &Path, compressed: &Path, destination: &Path) -> Result<()> {
    write_capture(original, compressed, destination, true)
}

pub fn overwrite_compressed(
    original: &Path,
    compressed: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<()> {
    ensure!(
        original.canonicalize()? != compressed.canonicalize()?,
        "原片與壓縮片必須是不同檔案"
    );
    let pending = prepare_capture(original, compressed, compressed, true)?;
    ensure!(!cancel.load(std::sync::atomic::Ordering::Relaxed), "已取消");
    pending
        .persist(compressed)
        .context("無法覆蓋壓縮片，請確認檔案未被其他程式使用")?;
    Ok(())
}

pub fn write_capture(
    original: &Path,
    compressed: &Path,
    destination: &Path,
    strict: bool,
) -> Result<()> {
    let pending = prepare_capture(original, compressed, destination, strict)?;
    pending
        .persist_noclobber(destination)
        .context("無法儲存成品，請確認檔案是否已存在")?;
    Ok(())
}

fn prepare_capture(
    original: &Path,
    compressed: &Path,
    destination: &Path,
    strict: bool,
) -> Result<tempfile::NamedTempFile> {
    let source = movie(&mut File::open(original)?).context("讀取原片失敗")?;
    let mut input = File::open(compressed)?;
    let target = movie(&mut input).context("讀取壓縮片失敗")?;
    ensure!(!target.open_ended, "影片尾端區塊沒有固定長度，無法安全寫入");
    let merged = merge(&source.data, &target.data, strict)?;
    let mut pending =
        tempfile::NamedTempFile::new_in(destination.parent().context("找不到成品資料夾")?)?;
    let output = pending.as_file_mut();
    input.rewind()?;
    copy_range(&mut input, output, target.start)?;
    if target.end < target.length {
        // Leave a free box in the original moov slot so media offsets keep working.
        let size = u32::try_from(target.end - target.start)?;
        output.write_all(&size.to_be_bytes())?;
        output.write_all(b"free")?;
        output.seek(SeekFrom::Start(target.end))?;
        input.seek(SeekFrom::Start(target.end))?;
        copy_range(&mut input, output, target.length - target.end)?;
    }
    output.write_all(&u32::try_from(merged.len() + 8)?.to_be_bytes())?;
    output.write_all(b"moov")?;
    output.write_all(&merged)?;
    output.sync_all()?;
    ensure!(movie(output)?.data == merged, "寫入後驗證失敗");
    Ok(pending)
}
