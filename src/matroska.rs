use crate::mp4::Capture;
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

const SEGMENT: u32 = 0x18538067;
const HEAD: u32 = 0x114d9b74;
const TAGS: u32 = 0x1254c367;
const VOID: u32 = 0xec;
const CRC: u32 = 0xbf;

struct Element {
    id: u32,
    start: u64,
    data: u64,
    end: u64,
}

fn integer(reader: &mut impl Read, size: bool) -> Result<u64> {
    let mut first = [0; 1];
    reader.read_exact(&mut first)?;
    let count = first[0].leading_zeros() as usize + 1;
    ensure!(count <= if size { 8 } else { 4 }, "EBML");
    let mut bytes = [0; 8];
    bytes[8 - count] = if size {
        first[0] & (0xffu16 >> count) as u8
    } else {
        first[0]
    };
    reader.read_exact(&mut bytes[9 - count..])?;
    Ok(u64::from_be_bytes(bytes))
}

fn elements(reader: &mut (impl Read + Seek), start: u64, end: u64) -> Result<Vec<Element>> {
    let mut result = Vec::new();
    let mut pos = start;
    while pos < end {
        reader.seek(SeekFrom::Start(pos))?;
        let id = integer(reader, false)? as u32;
        let length = integer(reader, true)?;
        let data = reader.stream_position()?;
        ensure!(data <= end && length <= end - data, "EBML");
        result.push(Element {
            id,
            start: pos,
            data,
            end: data + length,
        });
        pos = data + length;
    }
    Ok(result)
}

fn bytes(reader: &mut File, el: &Element) -> Result<Vec<u8>> {
    ensure!(el.end - el.data <= 128 * 1024 * 1024, "EBML");
    reader.seek(SeekFrom::Start(el.data))?;
    let mut data = vec![0; (el.end - el.data) as usize];
    reader.read_exact(&mut data)?;
    Ok(data)
}

fn size(value: u64, count: usize) -> Result<Vec<u8>> {
    ensure!(count <= 8 && value < (1u64 << (count * 7)) - 1, "EBML");
    Ok((value | (1 << (count * 7))).to_be_bytes()[8 - count..].to_vec())
}

fn element(id: u32, data: &[u8]) -> Result<Vec<u8>> {
    let mut result = id.to_be_bytes()[id.leading_zeros() as usize / 8..].to_vec();
    let width = (1..=8)
        .find(|width| (data.len() as u64) < (1u64 << (width * 7)) - 1)
        .context("EBML")?;
    result.extend(size(data.len() as u64, width)?);
    result.extend(data);
    Ok(result)
}

fn padded(len: usize) -> Result<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let width = (1..=8)
        .find(|w| len > *w && ((len - w - 1) as u64) < (1u64 << (7 * w)) - 1)
        .context("EBML")?;
    let mut padding = vec![VOID as u8];
    padding.extend(size((len - width - 1) as u64, width)?);
    padding.resize(len, 0);
    Ok(padding)
}

fn with_crc(id: u32, payload: &[u8]) -> Result<Vec<u8>> {
    let mut data = element(CRC, &crc32fast::hash(payload).to_le_bytes())?;
    data.extend(payload);
    element(id, &data)
}

fn preserve(data: &[u8], replacing_seek: bool) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    for el in elements(&mut std::io::Cursor::new(data), 0, data.len() as u64)? {
        if el.id == CRC {
            continue;
        }
        let payload = &data[el.data as usize..el.end as usize];
        if replacing_seek
            && el.id == 0x4dbb
            && payload.starts_with(&[0x53, 0xab, 0x84, 0x12, 0x54, 0xc3, 0x67])
        {
            continue;
        }
        result.extend(&data[el.start as usize..el.end as usize]);
    }
    Ok(result)
}

fn tag(name: &str, content: &[u8], binary: bool) -> Result<Vec<u8>> {
    let mut data = element(0x45a3, name.as_bytes())?;
    data.extend(element(if binary { 0x4485 } else { 0x4487 }, content)?);
    element(0x67c8, &data)
}

fn capture_tags(capture: &Capture) -> Result<Vec<u8>> {
    let mut data = element(0x63c0, &[])?;
    if capture.time > 0 {
        if let Some(time) =
            chrono::DateTime::from_timestamp(i64::try_from(capture.time)? - 2_082_844_800, 0)
        {
            data.extend(tag(
                "DATE_RECORDED",
                time.format("%Y-%m-%d %H:%M:%S").to_string().as_bytes(),
                false,
            )?);
        }
    }
    for (key, raw) in &capture.fields {
        let value = raw.get(16..).filter(|_| raw.get(4..8) == Some(b"data"));
        if let Some(value) = value.filter(|v| std::str::from_utf8(v).is_ok()) {
            data.extend(tag(&key.to_ascii_uppercase(), value, false)?);
        } else {
            data.extend(tag(&key.to_ascii_uppercase(), raw, true)?);
        }
    }
    for (key, raw) in &capture.boxes {
        let name = match key {
            b"smta" => "SAMSUNG_SMTA",
            b"cami" => "SAMSUNG_CAMI",
            b"auth" => "SAMSUNG_AUTH",
            b".xyz" => "QUICKTIME_XYZ",
            b"\xa9xyz" => "QUICKTIME_COPYRIGHT_XYZ",
            b"\xa9day" => "QUICKTIME_DAY",
            _ => continue,
        };
        data.extend(tag(name, raw, true)?);
    }
    element(0x7373, &data)
}

// Keep all cluster and cue offsets intact. Move the combined Tags to the end,
// replace their old slot with Void, and update the SeekHead in its reserved space.
pub fn write(source: &Path, output: &Path, capture: &Capture) -> Result<()> {
    let mut file = File::open(source)?;
    let length = file.metadata()?.len();
    let segment = elements(&mut file, 0, length)?
        .into_iter()
        .find(|el| el.id == SEGMENT)
        .context("Segment")?;
    ensure!(segment.end == length, "Segment");
    let children = elements(&mut file, segment.data, length)?;
    let head = children
        .first()
        .filter(|el| el.id == HEAD)
        .context("SeekHead")?;
    let room = children
        .get(1)
        .filter(|el| el.id == VOID)
        .map_or(head.end, |el| el.end)
        - head.start;
    let old = children.iter().find(|el| el.id == TAGS);
    let mut tags = Vec::new();
    if let Some(el) = old {
        tags = preserve(&bytes(&mut file, el)?, false)?;
    }
    tags.extend(capture_tags(capture)?);
    let tags = if source.extension().is_some_and(|s| s == "webm") {
        element(TAGS, &tags)?
    } else {
        with_crc(TAGS, &tags)?
    };
    let mut seeks = preserve(&bytes(&mut file, head)?, true)?;
    let mut entry = element(0x53ab, &TAGS.to_be_bytes())?;
    let offset = length - segment.data;
    let offset = offset.to_be_bytes();
    let first = offset.iter().position(|b| *b != 0).unwrap_or(7);
    entry.extend(element(0x53ac, &offset[first..])?);
    seeks.extend(element(0x4dbb, &entry)?);
    let mut head_data = if source.extension().is_some_and(|s| s == "webm") {
        element(HEAD, &seeks)?
    } else {
        with_crc(HEAD, &seeks)?
    };
    ensure!(
        head_data.len() as u64 <= room && room <= 1024 * 1024,
        "SeekHead"
    );
    head_data.extend(padded(room as usize - head_data.len())?);
    let mut result = File::create(output)?;
    file.rewind()?;
    ensure!(std::io::copy(&mut file, &mut result)? == length, "EBML");
    result.write_all(&tags)?;
    if let Some(el) = old {
        result.seek(SeekFrom::Start(el.start))?;
        result.write_all(&padded((el.end - el.start) as usize)?)?;
    }
    result.seek(SeekFrom::Start(head.start))?;
    result.write_all(&head_data)?;
    result.seek(SeekFrom::Start(segment.start + 4))?;
    result.write_all(&size(
        length - segment.data + tags.len() as u64,
        (segment.data - segment.start - 4) as usize,
    )?)?;
    result.sync_all()?;
    let mut check = File::open(output)?;
    let new_length = check.metadata()?.len();
    let top = elements(&mut check, 0, new_length)?;
    let new_segment = top.iter().find(|el| el.id == SEGMENT).context("Segment")?;
    let items = elements(&mut check, new_segment.data, new_segment.end)?;
    let written = items.iter().find(|el| el.id == TAGS).context("Tags")?;
    ensure!(
        written.start == length
            && bytes(&mut check, written)?
                == tags[tags.len() - (written.end - written.data) as usize..],
        "寫入後驗證失敗"
    );
    Ok(())
}
