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

fn merge(original: &[u8], compressed: &[u8]) -> Result<Vec<u8>> {
    let src = children(original)?;
    let dst = children(compressed)?;
    let times = times(get(&src, b"mvhd").context("找不到原片時間")?)?;
    ensure!(times[0] != 0, "原片缺少拍攝時間");
    let user = children(get(&src, b"udta").unwrap_or_default())?;
    ensure!(
        get(&user, b"smta").is_some() || get(&user, b"cami").is_some(),
        "原片缺少 Samsung 拍攝資料"
    );
    let mut tags = Vec::new();
    let mut copied = Vec::new();
    for tag in [b"auth", b"smta", b"cami", b".xyz", b"\xa9xyz", b"\xa9day"] {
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
            b"mvhd" => append(&mut output, tag, &stamp(data, times)?)?,
            b"trak" => append(&mut output, tag, &track(data, times)?)?,
            b"udta" | b"meta" => continue,
            _ => append(&mut output, tag, data)?,
        }
    }
    append(&mut output, b"udta", &tags)?;
    if let Some(source) = get(&src, b"meta") {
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

pub fn process(original: &Path, compressed: &Path, destination: &Path) -> Result<()> {
    let source = movie(&mut File::open(original)?).context("讀取原片失敗")?;
    let mut input = File::open(compressed)?;
    let target = movie(&mut input).context("讀取壓縮片失敗")?;
    ensure!(!target.open_ended, "影片尾端區塊沒有固定長度，無法安全寫入");
    let merged = merge(&source.data, &target.data)?;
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
    pending
        .persist_noclobber(destination)
        .context("無法儲存成品，請確認檔案是否已存在")?;
    Ok(())
}
